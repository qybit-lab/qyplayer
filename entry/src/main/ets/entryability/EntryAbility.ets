import { AbilityConstant, UIAbility, Want } from '@kit.AbilityKit';
import { rpc } from '@kit.IPCKit';
import { commonEventManager } from '@kit.BasicServicesKit';
import { accessibility } from '@kit.AccessibilityKit';
import { hilog } from '@kit.PerformanceAnalysisKit';
import { window } from '@kit.ArkUI';
import { playback } from '../model/Playback';

// The 'call' interface requires a Parcelable reply; the card ignores it.
class Done implements rpc.Parcelable {
  marshalling(out: rpc.MessageSequence): boolean {
    out.writeInt(0);
    return true;
  }

  unmarshalling(_in: rpc.MessageSequence): boolean {
    return true;
  }
}

const CARD_METHODS: string[] = ['toggle', 'next', 'previous'];

export default class EntryAbility extends UIAbility {
  // Card buttons arrive as 'call' events, also while the app has no window:
  // the system starts this ability in the background.
  onCreate(_want: Want, _launch: AbilityConstant.LaunchParam): void {
    for (const method of CARD_METHODS) {
      try {
        this.callee.on(method, (_data: rpc.MessageSequence): rpc.Parcelable => {
          playback.init(this.context);
          playback.fromCard(method).catch(() => hilog.error(0x0230, 'qyplayer', 'Card command failed'));
          return new Done();
        });
      } catch (_) {
        hilog.error(0x0230, 'qyplayer', 'Card commands unavailable');
      }
    }
  }

  private screenEvents?: commonEventManager.CommonEventSubscriber;
  private destroyed: boolean = false;

  onWindowStageCreate(stage: window.WindowStage): void {
    playback.init(this.context);
    stage.loadContent('pages/Index').catch(() => hilog.error(0x0230, 'qyplayer', 'Loading the library page failed'));
    this.observeScreen();
  }

  private async observeScreen(): Promise<void> {
    try {
      const off = commonEventManager.Support.COMMON_EVENT_SCREEN_OFF;
      const on = commonEventManager.Support.COMMON_EVENT_SCREEN_ON;
      const subscriber = await commonEventManager.createSubscriber({ events: [off, on] });
      if (this.destroyed) {
        return;
      }
      this.screenEvents = subscriber;
      commonEventManager.subscribe(subscriber, (error, data) => {
        if (!error && !this.destroyed) {
          AppStorage.setOrCreate('qyScreenOn', data.event === on);
        }
      });
    } catch (_) {
      // The foreground lifecycle also stops rendering on background transitions.
    }
  }

  // Swiping the app away destroys its window. With a background audio task
  // the system may keep the process alive and the music would go on with no
  // window to stop it, so stop here (the place is kept for the next start).
  onWindowStageDestroy(): void {
    playback.stopForExit();
  }

  onForeground(): void {
    AppStorage.setOrCreate('qyForeground', true);
    this.readMotionPreference();
    playback.setForeground(true);
  }

  private async readMotionPreference(): Promise<void> {
    try {
      const reduced = await accessibility.isAnimationReduceEnabled();
      AppStorage.setOrCreate('qyReduceMotion', reduced);
    } catch (_) {
      // The user-facing motion switch remains available if the setting is inaccessible.
    }
  }

  onBackground(): void {
    AppStorage.setOrCreate('qyForeground', false);
    playback.setForeground(false);
  }

  onDestroy(): void {
    this.destroyed = true;
    for (const method of CARD_METHODS) {
      try {
        this.callee.off(method);
      } catch (_) {}
    }
    playback.destroy();
    if (this.screenEvents !== undefined) {
      try {
        commonEventManager.unsubscribe(this.screenEvents);
      } catch (_) {}
    }
  }
}
