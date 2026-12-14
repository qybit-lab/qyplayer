import { UIAbility } from '@kit.AbilityKit';
import { commonEventManager } from '@kit.BasicServicesKit';
import { accessibility } from '@kit.AccessibilityKit';
import { hilog } from '@kit.PerformanceAnalysisKit';
import { window } from '@kit.ArkUI';
import { playback } from '../model/Playback';

export default class EntryAbility extends UIAbility {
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
    playback.destroy();
    if (this.screenEvents !== undefined) {
      try {
        commonEventManager.unsubscribe(this.screenEvents);
      } catch (_) {}
    }
  }
}
