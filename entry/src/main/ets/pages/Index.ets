import { common } from '@kit.AbilityKit';
import { uiMaterial } from '@kit.ArkUI';
import { image } from '@kit.ImageKit';
import { NativeStatus } from 'libqy.so';
import { chooseFiles, chooseFolder, Library, scanFolder, Track, TrackDetails } from '../model/Library';
import { store } from '../model/Store';
import { Line, currentLine, linePosition } from '../model/Lyrics';
import { Command, playback, PlayMode, modeName, nextMode } from '../model/Playback';
import { routeBadge, compactRouteBadge, pcmBadge } from '../model/Route';
import { Pulse } from './Pulse';

// Settings that survive a restart. PersistentStorage writes these AppStorage
// keys to the app's own storage whenever they change.
PersistentStorage.persistProp('qyMotion', true);
PersistentStorage.persistProp('qyPulseLook', 'line');

const BACK: string = '#0B1620';
const SURFACE: string = '#15242F';
const TEXT: string = '#EEF6F8';
const DIM: string = '#A9BEC8';
const MUTED: string = '#7F96A2';
const ACCENT: string = '#63BBD0';
const RULE: string = '#29FFFFFF';

class LibraryRow {
  path: string;
  title: string;
  track?: Track;
  songs: number = 0;

  constructor(path: string, title: string, track?: Track) {
    this.path = path;
    this.title = title;
    this.track = track;
  }
}

class Rows implements IDataSource {
  private rows: LibraryRow[] = [];
  private listeners: DataChangeListener[] = [];

  set(rows: LibraryRow[]): void {
    this.rows = rows;
    this.listeners.forEach((listener: DataChangeListener) => listener.onDataReloaded());
  }

  totalCount(): number { return this.rows.length; }
  getData(index: number): LibraryRow { return this.rows[index]; }
  registerDataChangeListener(listener: DataChangeListener): void { this.listeners.push(listener); }
  unregisterDataChangeListener(listener: DataChangeListener): void {
    this.listeners = this.listeners.filter((item: DataChangeListener) => item !== listener);
  }
}

function stamp(ms: number): string {
  const seconds: number = Math.max(0, Math.floor(ms / 1000));
  const minute = Math.floor(seconds / 60);
  return minute + ':' + (seconds % 60).toString().padStart(2, '0');
}

@Entry
@Component
struct Index {
  @StorageLink('qyRoute') outputDevice: string = '';
  @StorageLink('qyForeground') foreground: boolean = true;
  @StorageLink('qyScreenOn') screenOn: boolean = true;
  @StorageLink('qySpatial') spatial: boolean = false;
  @StorageLink('qyReduceMotion') @Watch('setMaterial') reduceMotion: boolean = false;
  @StorageLink('qyMotion') @Watch('setMaterial') dynamic: boolean = true;
  @StorageLink('qyPulseLook') pulseLook: string = 'line';
  @State private route: string = 'library';
  @State private libraryTitle: string = '';
  @State private count: number = 0;
  @State private folder: string = '';
  @State private busy: boolean = false;
  @State private message: string = '';
  @State private status?: NativeStatus = undefined;
  @State private details?: TrackDetails = undefined;
  @State private trackUri: string = '';
  @State private extension: string = '';
  @State private panel: string = 'cover';
  @State private folders: boolean = false;
  @State private paneWidth: number = 356;
  @State private paneHeight: number = 368;
  @State private compact: boolean = false;
  @State private sequence: string = '';
  @State private queueSize: number = 0;
  @State private artAlpha: number = 1;
  @State private oldArt?: image.PixelMap | Resource = undefined;
  @State private highlight: number = -1;
  @State private settingsOpen: boolean = false;
  @State private libraryKey: number = 0;
  @State private lastProblem: string = '';
  private underrunBase: number = 0;
  private dropoutTold: boolean = false;
  private lastIdentity: string = '';
  private rawDetails?: TrackDetails;
  private flashTimer: number = -1;
  private fadeTimer: number = -1;
  private playQueue: Rows = new Rows();
  private queueScroller: Scroller = new Scroller();
  @State private lyricIndex: number = -1;
  @State private lyricOffset: number = 0;
  @State private aligning: boolean = false;
  @State private dragging: boolean = false;
  @State private dragMs: number = 0;
  private library: Library = new Library();
  private rows: Rows = new Rows();
  private lyricScroll: Scroller = new Scroller();
  private browseScroll: Scroller = new Scroller();
  @State private material?: uiMaterial.ImmersiveMaterial = undefined;
  @State private lens?: uiMaterial.ImmersiveMaterial = undefined;
  private lastLyricSet?: TrackDetails;
  private seekUntil: number = 0;
  private seekTarget: number = 0;

  private motion(): boolean {
    return this.dynamic && !this.reduceMotion && this.foreground && this.screenOn;
  }

  private setMaterial(): void {
    if (uiMaterial.isImmersiveMaterialSupported()) {
      const elegant = uiMaterial.getGlobalMaterialLevel() !== uiMaterial.MaterialLevel.SMOOTH;
      this.material = new uiMaterial.ImmersiveMaterial({
        style: elegant ? uiMaterial.ImmersiveStyle.REGULAR : uiMaterial.ImmersiveStyle.THIN,
        applyShadow: true, materialColor: '#C3142430'
      });
      const animated = this.dynamic && !this.reduceMotion;
      this.lens = new uiMaterial.ImmersiveMaterial({
        style: uiMaterial.ImmersiveStyle.THIN, materialColor: '#9A1C2C37',
        interactive: animated, applyShadow: false,
        lightEffect: elegant && animated ? { color: '#C9EAF2' } : null
      });
    }
  }

  aboutToAppear(): void {
    this.setMaterial();
    playback.observe((status: NativeStatus, details?: TrackDetails) => this.refresh(status, details));
    this.restoreLibrary();
  }

  private adopt(library: Library): void {
    this.library = library;
    this.libraryKey++;
    this.folders = library.root.length > 0 && library.tracks.some((t: Track) => t.relative.includes('/'));
    this.libraryTitle = library.title;
    this.count = library.tracks.length;
    this.changeFolder('');
  }

  // Show last run's library at once from the saved list, put the queue back
  // paused where it stopped, then rescan a folder in the background.
  private async restoreLibrary(): Promise<void> {
    if (this.count > 0) {
      return;
    }
    const restored = await playback.restoreLast();
    if (restored === undefined || restored.library.tracks.length === 0 || this.count > 0) {
      return;
    }
    if (!restored.usable) {
      this.message = '系统没有保留对“' + restored.library.title + '”的访问权限，请重新选择';
      return;
    }
    this.adopt(restored.library);
    if (restored.library.root.length > 0) {
      try {
        const fresh = await scanFolder(restored.library.root);
        const before = restored.library.tracks.map((t: Track) => t.uri + '|' + t.lyricsUri).join('\n');
        const after = fresh.tracks.map((t: Track) => t.uri + '|' + t.lyricsUri).join('\n');
        // The queue keeps its own track list, so replacing the library is safe.
        if (before !== after && this.library === restored.library) {
          fresh.title = restored.library.title;
          this.adopt(fresh);
          store.saveLibrary(fresh, false);
        }
      } catch (_) {
        // The saved list stays; files that are gone report when played.
      }
    }
  }

  aboutToDisappear(): void {
    playback.observe();
    clearTimeout(this.flashTimer);
    clearTimeout(this.fadeTimer);
  }

  onBackPress(): boolean {
    if (this.settingsOpen) {
      this.settingsOpen = false;
      return true;
    }
    if (this.route === 'player' && this.panel !== 'cover') {
      this.openPanel('cover');
      return true;
    }
    if (this.route === 'player') {
      this.openPage('library');
      return true;
    }
    if (this.folder.length > 0) {
      this.changeFolder(this.folder.slice(0, Math.max(0, this.folder.lastIndexOf('/'))));
      return true;
    }
    return false;
  }

  private refresh(status: NativeStatus, details?: TrackDetails): void {
    const track = playback.track(status);
    const id = status.generation + '/' + status.track;
    const changed = id !== this.lastIdentity;
    if (changed || this.rawDetails !== details) {
      const previous = this.rawDetails?.cover ?? this.poster(this.trackUri);
      if (this.motion() && this.panel === 'cover' && this.route === 'player' &&
          this.trackUri.length > 0 && (changed || details?.cover !== this.rawDetails?.cover)) {
        clearTimeout(this.fadeTimer);
        this.oldArt = previous;
        this.artAlpha = 1;
        this.getUIContext().animateTo({ duration: 215, curve: Curve.EaseOut }, () => { this.artAlpha = 0; });
        this.fadeTimer = setTimeout(() => { this.oldArt = undefined; }, 235);
      }
      this.rawDetails = details;
      this.details = details;
    }
    const notice = playback.takeNotice(status);
    if (notice) {
      this.lastProblem = notice;
      this.toast(notice);
    }
    if (changed) {
      this.underrunBase = status.underruns + status.systemUnderruns;
      this.dropoutTold = false;
      this.lastIdentity = id;
      this.trackUri = track?.uri ?? '';
      this.extension = track?.extension ?? '';
      this.queueSize = playback.queue(status).length;
      this.sequence = this.queueSize > 0 ? (status.track + 1) + '  /  ' + this.queueSize : '';
      this.seekUntil = 0;
      this.dragging = false;
      this.highlight = -1;
      this.lyricIndex = -1;
      this.aligning = false;
      this.lyricOffset = track?.lyricOffsetMs ?? 0;
    }
    // Repeated dropouts in one track are audible: say so once, without numbers.
    if (!this.dropoutTold && status.underruns + status.systemUnderruns - this.underrunBase >= 3) {
      this.dropoutTold = true;
      this.toast('播放出现断续，可能是系统繁忙');
    }
    this.status = status;
    if (this.seekUntil > 0 &&
      (Math.abs(status.positionMs - this.seekTarget) < 360 || Date.now() >= this.seekUntil)) {
      this.seekUntil = 0;
    }
    this.syncLyrics();
  }

  private toast(message: string): void {
    try {
      this.getUIContext().getPromptAction().showToast({ message: message, duration: 4000 });
    } catch (_) {
      this.message = message;
    }
  }

  private animate(change: () => void): void {
    if (this.motion()) {
      this.getUIContext().animateTo({ duration: 240, curve: Curve.EaseOut }, change);
    } else {
      change();
    }
  }

  private openPage(page: string): void {
    this.settingsOpen = false;
    this.animate(() => {
      this.route = page;
      this.panel = 'cover';
    });
  }

  private openPanel(panel: string): void {
    this.aligning = false;
    if (panel === 'queue' && this.status !== undefined) {
      this.playQueue.set(playback.queue(this.status).map((track: Track) => new LibraryRow(track.uri, track.title, track)));
    }
    this.animate(() => { this.panel = this.panel === panel ? 'cover' : panel; });
  }

  private duration(): number {
    return this.status?.durationMs || this.details?.duration || 0;
  }

  private shownPosition(): number {
    if (this.dragging) {
      return this.dragMs;
    }
    return this.seekUntil > 0 ? this.seekTarget : this.status?.positionMs ?? 0;
  }

  private syncLyrics(): void {
    if (this.aligning) { return; }
    const index = currentLine(this.details?.lyrics ?? [], this.shownPosition(), this.lyricOffset);
    if (index !== this.lyricIndex || this.lastLyricSet !== this.details) {
      this.lyricIndex = index;
      this.lastLyricSet = this.details;
      if (index >= 0 && this.route === 'player' && this.panel === 'lyrics') {
        this.lyricScroll.scrollToIndex(index, this.motion() && !this.dragging, ScrollAlign.CENTER);
      }
    }
  }

  private setAlignment(offset: number): void {
    if (!this.status) { return; }
    const track = playback.track(this.status);
    if (!track) { return; }
    track.lyricOffsetMs = offset;
    this.lyricOffset = offset;
    this.aligning = false;
    this.lyricIndex = -1;
    this.syncLyrics();
  }

  // A tap returns to the cover (as a tap on the cover opened the lyrics); a
  // long press jumps to the line. While aligning, a tap picks the line.
  private tapLyrics(line?: Line, index: number = -1): void {
    if (this.aligning && line !== undefined) {
      this.tapLine(line, index);
    } else if (!this.aligning) {
      this.openPanel('cover');
    }
  }

  private tapLine(line: Line, index: number): void {
    if (this.aligning) {
      if (!this.status || this.dragging || this.seekUntil > 0) { return; }
      const offset = playback.lyricOffsetForTap(this.status, line.time);
      if (offset === undefined) { return; }
      this.setAlignment(offset);
    } else {
      this.seek(linePosition(line, this.lyricOffset, this.duration()));
    }
    this.highlight = index;
    clearTimeout(this.flashTimer);
    this.flashTimer = setTimeout(() => { this.highlight = -1; }, 340);
  }

  private seek(value: number): void {
    this.seekTarget = value;
    this.seekUntil = Date.now() + 2500;
    playback.command(Command.Seek, value);
    this.syncLyrics();
  }

  private changeFolder(folder: string): void {
    this.folder = folder;
    const prefix = folder.length > 0 ? folder + '/' : '';
    const folders = new Map<string, LibraryRow>();
    const songs: LibraryRow[] = [];
    for (const track of this.library.tracks) {
      if (!this.folders) {
        songs.push(new LibraryRow(track.uri, track.title, track));
      } else if (track.relative.startsWith(prefix)) {
        const rest = track.relative.slice(prefix.length);
        const slash = rest.indexOf('/');
        if (slash >= 0) {
          const name = rest.slice(0, slash);
          const dir = folders.get(name) ?? new LibraryRow(prefix + name, name);
          dir.songs++;
          folders.set(name, dir);
        } else {
          songs.push(new LibraryRow(track.uri, track.title, track));
        }
      }
    }
    const directories = Array.from(folders.values()).sort((a: LibraryRow, b: LibraryRow) => a.title.localeCompare(b.title));
    this.rows.set(directories.concat(songs));
    if (this.rows.totalCount() > 0 && this.route === 'library') {
      this.browseScroll.scrollToIndex(0);
    }
  }

  private async select(useFolder: boolean): Promise<void> {
    if (this.busy) {
      return;
    }
    this.busy = true;
    this.message = '';
    try {
      const context = this.getUIContext().getHostContext() as common.UIAbilityContext;
      const library = useFolder ? await chooseFolder(context) : await chooseFiles(context);
      if (library !== undefined) {
        this.adopt(library);
        store.saveLibrary(library, true);
      }
    } catch (_) {
      this.message = useFolder ? '无法读取所选目录。可以改为选择音乐文件。' : '无法读取所选文件。';
    } finally {
      this.busy = false;
    }
  }

  private async exportReport(): Promise<void> {
    try {
      const context = this.getUIContext().getHostContext() as common.UIAbilityContext;
      const summary = await playback.diagnosticSummary();
      const prompt = this.getUIContext().getPromptAction();
      const choice = await prompt.showDialog({
        title: '播放诊断预览',
        message: summary,
        buttons: [{ text: '取消', color: '#808080' }, { text: '保存摘要', color: '#28798D' },
          { text: '附加快照…', color: '#28798D' }]
      });
      if (choice.index !== 1 && choice.index !== 2) { return; }
      const detailed = choice.index === 2;
      if (detailed) {
        const consent = await prompt.showDialog({
          title: '附加系统音频快照？',
          message: '系统会附加未经脱敏的原始信息，可能包含设备标识和会话信息。仅建议本机排查，分享前请先检查文件。',
          buttons: [{ text: '取消', color: '#808080' }, { text: '附加并保存', color: '#28798D' }]
        });
        if (consent.index !== 1) { return; }
      }
      if (await playback.exportDiagnostics(context, summary, detailed)) {
        this.message = '播放诊断已保存';
      }
    } catch (_) {
      this.message = '无法保存播放诊断';
    }
  }

  private selectRow(row: LibraryRow): void {
    if (row.track === undefined) {
      this.changeFolder(row.path);
    } else {
      playback.play(this.library, row.track);
      this.openPage('player');
    }
  }

  private toggle(): void {
    playback.command(this.status?.playIntent === 1 ? Command.Pause : Command.Resume);
  }

  private tint(): string {
    return this.details?.accent ?? ACCENT;
  }

  private poster(uri: string): Resource {
    let id = 0;
    for (let j = Math.max(0, uri.length - 24); j < uri.length; j++) {
      id = (id * 31 + uri.charCodeAt(j)) % 3;
    }
    return id === 0 ? $r('app.media.horizon_0') :
      id === 1 ? $r('app.media.horizon_1') : $r('app.media.horizon_2');
  }

  private sourceText(): string {
    const s = this.status;
    if (s === undefined || !s.sourceRate) {
      if (s?.error) { return '未建立音频流'; }
      // A queue restored from the last run opens its file on play.
      return s?.running && !s.playIntent ? '按播放继续' : '读取中';
    }
    const rate = (s.sourceRate / 1000) + ' kHz';
    if (s.lossy) {
      return this.bitrate() ? this.bitrate() + ' kbps  ·  ' + rate : rate;
    }
    return s.sourceBits + (s.sourceFloat ? ' float' : ' bit') + '  ·  ' + rate;
  }

  private bitrate(): number {
    if (this.status?.fileBytes && this.duration() > 0) {
      return Math.round(this.status.fileBytes * 8 / this.duration());
    }
    return this.details?.kbps ?? 0;
  }

  private subtitle(): string {
    const artist = this.details?.artist ?? '';
    const album = this.details?.album ?? '';
    if (artist || album) {
      return artist && album ? artist + '  ·  ' + album : artist || album;
    }
    const relative = this.status ? playback.track(this.status)?.relative ?? '' : '';
    const segments = relative.split('/');
    return segments.length > 1 ? segments[segments.length - 2] : '本地音乐';
  }

  @Builder
  private Icon(source: Resource, size: number, ink: string) {
    Image(source).width(size).height(size).fillColor(ink).draggable(false)
  }

  @Builder
  private Tool(source: Resource, label: string, run: () => void, selected: boolean = false) {
    Button({ type: ButtonType.Circle }) {
      this.Icon(source, 21, selected ? this.tint() : TEXT)
    }.width(44).height(44).backgroundColor(this.lens ? Color.Transparent : SURFACE)
      .systemMaterial(this.lens).accessibilityText(label).onClick(run)
  }

  @Builder
  private TransportIcon(source: Resource, label: string, run: () => void, size: number, ink: string) {
    Button({ type: ButtonType.Circle }) {
      this.Icon(source, size, ink)
    }.width(46).height(46).accessibilityText(label).backgroundColor(Color.Transparent).onClick(run)
  }

  @Builder
  private PlayButton(size: number) {
    Button({ type: ButtonType.Circle }) {
      Stack() {
        Image($r('app.media.ic_play')).fillColor(BACK).width(size * 0.48).height(size * 0.48)
          .opacity(this.status?.playIntent === 1 ? 0 : 1)
          .rotate({ angle: this.status?.playIntent === 1 ? 28 : 0 })
          .animation({ duration: this.motion() ? 160 : 0, curve: Curve.EaseOut })
        Image($r('app.media.ic_pause')).fillColor(BACK).width(size * 0.43).height(size * 0.43)
          .opacity(this.status?.playIntent === 1 ? 1 : 0)
          .rotate({ angle: this.status?.playIntent === 1 ? 0 : -28 })
          .animation({ duration: this.motion() ? 160 : 0, curve: Curve.EaseOut })
      }
    }.width(size).height(size).backgroundColor(this.tint())
      .accessibilityText(this.status?.playIntent === 1 ? '暂停' : '播放').onClick(() => this.toggle())
  }

  @Builder
  private Mini() {
    Row({ space: 11 }) {
      Image(this.details?.cover ?? this.poster(this.trackUri)).width(48).height(48).borderRadius(12)
        .objectFit(ImageFit.Cover).geometryTransition('playingCover').onClick(() => this.openPage('player'))
      Column({ space: 5 }) {
        Text(this.details?.title ?? '').fontSize(16).fontWeight(FontWeight.Medium).fontColor(TEXT)
          .maxLines(1).textOverflow({ overflow: TextOverflow.Ellipsis })
        Text(this.extension + '   ' + this.sourceText()).fontSize(11).fontColor(this.tint()).maxLines(1)
          .textOverflow({ overflow: TextOverflow.Ellipsis })
      }.layoutWeight(1).alignItems(HorizontalAlign.Start).onClick(() => this.openPage('player'))
      this.PlayButton(40)
      this.TransportIcon($r('app.media.ic_next'), '下一首', () => playback.command(Command.Next), 22, TEXT)
    }.width('100%').padding({ left: 10, right: 4, top: 10, bottom: 10 }).borderRadius(22)
      .backgroundColor(this.material ? Color.Transparent : SURFACE).systemMaterial(this.material)
  }

  @Builder
  private TrackRow(row: LibraryRow, index: number, queued: boolean) {
    Row({ space: 14 }) {
      if (row.track === undefined) {
        Stack() {
          this.Icon($r('app.media.ic_folder'), 24, ACCENT)
        }.width(46).height(46).backgroundColor('#1C63BBD0').borderRadius(13)
      } else if (row.track.uri === this.trackUri) {
        Image(this.details?.cover ?? this.poster(row.track.uri)).objectFit(ImageFit.Cover)
          .width(46).height(46).borderRadius(12)
      } else {
        Text((index + 1).toString().padStart(2, '0')).fontColor(MUTED).fontFamily('monospace')
          .fontSize(13).width(33).textAlign(TextAlign.Center)
      }
      Column({ space: 5 }) {
        Text(row.track?.uri === this.trackUri ? this.details?.title ?? row.title : row.title)
          .fontSize(16).fontWeight(FontWeight.Medium).fontColor(row.track?.uri === this.trackUri ? this.tint() : TEXT)
          .maxLines(1).textOverflow({ overflow: TextOverflow.Ellipsis })
        if (row.track === undefined) {
          Text(row.songs + ' 首').fontSize(12).fontColor(MUTED)
        } else {
          Text(row.track.uri === this.trackUri ? this.subtitle() :
            row.track.relative.includes('/') ? row.track.relative.slice(0, row.track.relative.lastIndexOf('/')) : '本地音乐')
            .fontColor(MUTED).fontSize(12).maxLines(1).textOverflow({ overflow: TextOverflow.Ellipsis })
        }
      }.layoutWeight(1).alignItems(HorizontalAlign.Start)
      if (row.track === undefined) {
        this.Icon($r('app.media.ic_arrow'), 16, MUTED)
      } else if (row.track.uri === this.trackUri) {
        this.Icon(this.status?.playing === 1 ? $r('app.media.ic_pulse') : $r('app.media.ic_pause'), 21, this.tint())
      } else {
        Text(row.track.extension).fontSize(10).fontFamily('monospace').fontWeight(FontWeight.Medium)
          .fontColor(row.track.extension === 'FLAC' ? ACCENT : DIM).letterSpacing(0.5)
          .border({ width: 0.7, color: RULE, radius: 5 }).padding({ left: 6, right: 6, top: 3, bottom: 3 })
      }
    }.padding({ left: 3, right: 4 }).width('100%').height(68).onClick(() => {
      if (queued && this.status) {
        if (index !== this.status.track) {
          playback.selectIndex(this.status, index);
        }
        this.openPanel('cover');
      } else {
        this.selectRow(row);
      }
    })
  }

  @Builder
  private ImportButton(folder: boolean) {
    Button({ type: ButtonType.Capsule }) {
      Row({ space: 7 }) {
        this.Icon(folder ? $r('app.media.ic_folder') : $r('app.media.ic_files'), 18, folder ? BACK : TEXT)
        Text(folder ? '选择目录' : '选择文件').fontSize(15).fontWeight(FontWeight.Medium)
          .fontColor(folder ? BACK : TEXT)
      }
    }.height(48).layoutWeight(1).backgroundColor(folder ? ACCENT : SURFACE)
      .onClick(() => { this.select(folder); })
  }

  @Builder
  private EmptyLibrary() {
    Column({ space: 16 }) {
      if (this.busy) {
        LoadingProgress().width(44).height(44).color(ACCENT)
        Text('正在读取音乐').fontColor(TEXT).fontSize(17)
      } else {
        Stack() {
          Image($r('app.media.horizon_1')).width(128).height(128).borderRadius(16)
            .rotate({ angle: -15 }).offset({ x: -44, y: 12 })
          Image($r('app.media.horizon_2')).width(128).height(128).borderRadius(16)
            .rotate({ angle: 15 }).offset({ x: 44, y: 12 })
          Image($r('app.media.horizon_0')).width(142).height(142).borderRadius(18)
            .shadow({ radius: 18, color: '#75050B10', offsetY: 7 })
        }.width('100%').height(184)
        Text(this.libraryTitle ? '这里没有可播放的音乐' : '从你的音乐开始')
          .fontSize(24).fontWeight(FontWeight.Bold).fontColor(TEXT)
        Text('FLAC     /     WAV     /     MP3').fontSize(12).fontFamily('monospace')
          .fontColor(DIM).letterSpacing(1)
        Row({ space: 12 }) {
          this.ImportButton(true)
          this.ImportButton(false)
        }.margin({ top: 14 }).width('100%').constraintSize({ maxWidth: 350 })
      }
    }.width('100%').justifyContent(FlexAlign.Center).padding({ top: 12, bottom: 32 })
  }

  @Builder
  private Settings() {
    Column({ space: 6 }) {
      Row() {
        this.Icon($r('app.media.ic_pulse'), 20, ACCENT)
        Text(this.reduceMotion ? '原音律动 · 系统减少动画' : '原音律动').fontColor(TEXT)
          .fontSize(15).layoutWeight(1).margin({ left: 12 })
        Toggle({ type: ToggleType.Switch, isOn: this.dynamic && !this.reduceMotion }).selectedColor('#3E95AA')
          .enabled(!this.reduceMotion).onChange((value: boolean) => { this.dynamic = value; })
      }.height(44).width('100%')
      if (this.dynamic && !this.reduceMotion) {
        Row({ space: 8 }) {
          Text('样式').fontSize(13).fontColor(MUTED).layoutWeight(1).margin({ left: 32 })
          this.LookChoice('line', '线条')
          this.LookChoice('particles', '粒子')
        }.height(36).width('100%')
      }
      Divider().color(RULE).margin({ top: 2, bottom: 2 })
      // For reporting a problem; not needed to listen to music.
      Row({ space: 12 }) {
        this.Icon($r('app.media.ic_files'), 16, MUTED)
        Text('导出播放诊断').fontSize(13).fontColor(MUTED).layoutWeight(1)
        this.Icon($r('app.media.ic_arrow'), 14, MUTED)
      }.width('100%').height(36).onClick(() => {
        this.settingsOpen = false;
        this.exportReport();
      })
    }.padding({ left: 18, right: 18, top: 6, bottom: 6 }).borderRadius(20)
      .backgroundColor(this.material ? Color.Transparent : SURFACE).systemMaterial(this.material)
  }

  @Builder
  private LookChoice(look: string, label: string) {
    Text(label).fontSize(13).fontColor(this.pulseLook === look ? BACK : DIM)
      .backgroundColor(this.pulseLook === look ? ACCENT : '#13FFFFFF')
      .padding({ left: 12, right: 12, top: 5, bottom: 5 }).borderRadius(14)
      .accessibilityText('律动样式：' + label).onClick(() => { this.pulseLook = look; })
  }

  @Builder
  private BrowseMode(title: string, folders: boolean) {
    Text(title).fontSize(16).fontWeight(this.folders === folders ? FontWeight.Bold : FontWeight.Regular)
      .fontColor(this.folders === folders ? ACCENT : DIM).height(42)
      .onClick(() => {
        this.folders = folders;
        this.changeFolder('');
      })
  }

  @Builder
  private LibraryView() {
    Column({ space: 10 }) {
      Row({ space: 9 }) {
        Image($r('app.media.qy_mark')).width(27).height(27)
        Text('qyplayer').fontSize(23).fontWeight(FontWeight.Bold).fontColor(TEXT).letterSpacing(-0.6)
        Blank()
        if (this.count > 0) {
          Button({ type: ButtonType.Circle }) { this.Icon($r('app.media.ic_plus'), 22, TEXT) }
            .width(44).height(44).accessibilityText('添加音乐').backgroundColor(this.lens ? Color.Transparent : SURFACE)
            .systemMaterial(this.lens).bindMenu([
              { value: '选择目录', action: () => { this.select(true); } },
              { value: '选择文件', action: () => { this.select(false); } }
            ])
        }
        this.Tool($r('app.media.ic_tune'), '设置', () => {
          this.animate(() => { this.settingsOpen = !this.settingsOpen; });
        }, this.settingsOpen)
      }.width('100%')
      if (this.settingsOpen) {
        this.Settings()
      }
      if (this.message) {
        Text(this.message).fontColor(ACCENT).fontSize(13).width('100%').onClick(() => { this.message = ''; })
      }
      if (this.count === 0 || this.busy) {
        Scroll() { this.EmptyLibrary() }.layoutWeight(1).width('100%').scrollBar(BarState.Off)
      } else {
        Row({ space: 12 }) {
          if (this.folder.length > 0) {
            this.Tool($r('app.media.ic_back'), '上一级', () => { this.onBackPress(); })
          }
          Column({ space: 5 }) {
            Text(this.folder.split('/').pop() || '本地音乐').fontColor(TEXT).fontSize(30)
              .fontWeight(FontWeight.Bold).maxLines(1).textOverflow({ overflow: TextOverflow.Ellipsis })
            Text(this.folder || this.libraryTitle).fontSize(13).fontColor(DIM).maxLines(1)
              .textOverflow({ overflow: TextOverflow.Ellipsis })
          }.layoutWeight(1).alignItems(HorizontalAlign.Start)
          Button({ type: ButtonType.Circle }) { this.Icon($r('app.media.ic_play'), 20, BACK) }
            .width(46).height(46).backgroundColor(ACCENT).accessibilityText('从第一首开始播放')
            .onClick(() => {
              const first = this.library.tracks.find((track: Track) => !this.folder || track.relative.startsWith(this.folder + '/'));
              if (first) { this.selectRow(new LibraryRow(first.uri, first.title, first)); }
            })
        }.width('100%').padding({ top: 10 })
        Row({ space: 20 }) {
          this.BrowseMode('全部歌曲', false)
          this.BrowseMode('文件夹', true)
          Blank()
          Text('共 ' + this.count + ' 首').fontColor(MUTED).fontSize(13)
        }.width('100%')
        List({ scroller: this.browseScroll }) {
          LazyForEach(this.rows, (row: LibraryRow, index: number) => {
            ListItem() { this.TrackRow(row, index, false) }
          }, (row: LibraryRow, index: number) => this.libraryKey + '/' + index + '/' + row.path)
        }.layoutWeight(1).width('100%').scrollBar(BarState.Off)
          .divider({ strokeWidth: 0.5, color: '#18FFFFFF', startMargin: 50 })
      }
      if (this.trackUri) {
        this.Mini()
      }
    }.width('100%').height('100%').padding({ left: 20, right: 20, top: 15, bottom: 16 })
  }

  private spec(rate: number = 0, bits: number = 0, fp: number = 0): string {
    return rate ? (bits ? bits + (fp ? ' float' : ' bit') + '  /  ' : '') + (rate / 1000) + ' kHz' : '—';
  }

  private readSpec(): string {
    const s = this.status;
    if (!s?.readRate) { return '—'; }
    const bits = s.readSample === 1 ? 16 : s.readSample === 2 ? 24 : 32;
    return this.spec(s.readRate, bits, s.readSample === 4 ? 1 : 0);
  }

  private channels(channels: number = 0): string {
    return channels === 2 ? '立体声' : channels === 1 ? '单声道' : '声道未确认';
  }

  // Keep the builder input constant. ArkUI observes the snapshot inside
  // each Text update, including when this panel is already on screen.
  private linkName(step: number): string {
    if (step === 1) { return '文件 · ' + this.extension; }
    if (step === 2) { return '解码'; }
    if (step === 3) { return '输出'; }
    return '设备';
  }

  private linkValue(step: number): string {
    const s = this.status;
    if (step === 1) { return this.spec(s?.fileRate, s?.fileBits); }
    if (step === 2) { return this.spec(s?.sourceRate, s?.sourceBits, s?.sourceFloat); }
    if (step === 3) { return this.readSpec(); }
    return this.outputDevice || '未报告';
  }

  private linkNote(step: number): string {
    const s = this.status;
    if (step === 1) {
      return this.channels(s?.fileChannels) + (s?.lossy ? '  ·  有损' : '') +
        (this.bitrate() ? '  ·  平均 ' + this.bitrate() + ' kbps' : '');
    }
    if (step === 2) { return '自有解码器  ·  ' + this.channels(s?.sourceChannels); }
    if (step === 3) {
      if (!s?.readRate) { return '尚未建立输出'; }
      let path = s.direct === 2 ? '设备支持直通，实际通路未确认' :
        s.direct === 1 ? '未报告直通支持' : '是否直通未知';
      if (s.direct === 2 && !s.sourceFloat && s.outputBits > s.sourceBits) {
        // The direct-capable container was chosen; pack only pads the low bits.
        path += '（补零至 ' + s.outputBits + ' bit）';
      }
      // Only an exception is worth a word: effects still applied by the system.
      return s.streamEffect === 1 ? path + '  ·  应用保持原始 PCM' : path + '  ·  系统音效可能仍在生效';
    }
    if (this.spatial) { return '系统空间音频已开启，会改变声音，可在系统设置中关闭'; }
    return '最终硬件采样率与位深由系统决定';
  }

  @Builder
  private LinkStep(step: number) {
    Row({ space: 12 }) {
      Text('0' + step).fontFamily('monospace').fontSize(11).fontColor(this.tint())
        .backgroundColor('#13FFFFFF').textAlign(TextAlign.Center).width(29).height(29).borderRadius(15)
      Column({ space: 4 }) {
        Row({ space: 6 }) {
          Text(this.linkName(step)).fontSize(14).fontColor(TEXT).fontWeight(FontWeight.Medium)
          Text(this.linkValue(step)).fontSize(13).fontFamily('monospace').fontColor(this.tint()).layoutWeight(1).textAlign(TextAlign.End)
            .maxLines(2).minFontSize(10).maxFontSize(13)
        }.width('100%')
        Text(this.linkNote(step)).fontSize(12).fontColor(DIM).width('100%')
      }.layoutWeight(1)
    }.width('100%').padding({ top: 9, bottom: 9 })
  }

  private routeIcon(): Resource {
    if (this.outputDevice.includes(' + ')) { return $r('app.media.ic_pulse'); }
    if (this.outputDevice.includes('蓝牙')) { return $r('app.media.ic_bt'); }
    if (this.outputDevice.includes('USB')) { return $r('app.media.ic_usb'); }
    if (this.outputDevice.includes('有线')) { return $r('app.media.ic_wired'); }
    if (this.outputDevice.includes('扬声器')) { return $r('app.media.ic_speaker'); }
    return $r('app.media.ic_pulse');
  }

  @Builder
  private Badge(step: number) {
    Row({ space: 4 }) {
      this.Icon(step === 1 ? $r('app.media.ic_files') : step === 2 ? $r('app.media.ic_pulse') :
        this.routeIcon(), 14, this.tint())
      Text(step === 1 ? this.extension || '—' : step === 2 ? pcmBadge(this.status?.readSample ?? 0) :
        routeBadge(this.outputDevice)).fontFamily('monospace').fontColor(this.tint()).fontSize(12).fontWeight(FontWeight.Medium)
        .maxLines(1).minFontSize(9).maxFontSize(12).textOverflow({ overflow: TextOverflow.Ellipsis }).flexShrink(1)
    }.height(31).padding({ left: 6, right: 6 }).borderRadius(8).layoutWeight(1)
      .justifyContent(FlexAlign.Center).backgroundColor('#12FFFFFF').border({ color: RULE, width: 0.6, radius: 8 })
  }

  @Builder
  private Chain() {
    Scroll() {
      Column() {
        Row({ space: 5 }) {
          this.Badge(1)
          this.Icon($r('app.media.ic_arrow'), 13, MUTED)
          this.Badge(2)
          this.Icon($r('app.media.ic_arrow'), 13, MUTED)
          this.Badge(3)
        }.width('100%').padding({ top: 8, bottom: 8 })
        this.LinkStep(1)
        this.LinkStep(2)
        this.LinkStep(3)
        this.LinkStep(4)
      }.width('100%').padding({ left: 16, right: 16, top: 6, bottom: 16 })
    }.width('100%').constraintSize({ maxHeight: '100%' }).borderRadius(24)
      .backgroundColor(this.material ? Color.Transparent : SURFACE).systemMaterial(this.material)
      .scrollBar(BarState.Auto)
  }

  @Builder
  private Lyrics() {
    if (this.details?.lyrics.length) {
      List({ scroller: this.lyricScroll }) {
        ForEach(this.details?.lyrics ?? [], (line: Line, i: number) => {
          ListItem() {
            Text(line.text).fontSize(i === this.lyricIndex ? 23 : 18)
              .fontWeight(i === this.lyricIndex ? FontWeight.Bold : FontWeight.Medium)
              .fontColor(i === this.highlight ? TEXT : i === this.lyricIndex ? this.tint() : DIM)
              .opacity(i === this.lyricIndex ? 1 : Math.abs(i - this.lyricIndex) === 1 ? 0.76 : 0.53)
              .textAlign(TextAlign.Center).width('100%').padding({ top: 13, bottom: 13 })
              .animation({ duration: this.motion() ? 210 : 0, curve: Curve.EaseOut })
              .onClick(() => this.tapLyrics(line, i))
              .gesture(LongPressGesture({ duration: 450 }).onAction(() => {
                if (!this.aligning) { this.tapLine(line, i); }
              }))
          }
        }, (line: Line) => this.trackUri + '/' + line.time + '/' + line.text)
      }.width('100%').height('100%').scrollBar(BarState.Off)
        .onClick(() => this.tapLyrics())
        .contentStartOffset(Math.max(0, this.paneHeight / 2 - 30))
        .contentEndOffset(Math.max(0, this.paneHeight / 2 - 30))
        .onAppear(() => {
          if (this.lyricIndex >= 0) {
            this.lyricScroll.scrollToIndex(this.lyricIndex, false, ScrollAlign.CENTER);
          }
        })
    } else {
      Column({ space: 14 }) {
        this.Icon($r('app.media.ic_lyrics'), 32, this.tint())
        Text('暂无歌词').fontColor(TEXT).fontSize(19)
        Text('将同名 UTF-8 歌词与歌曲放在同一目录，\n或在选择文件时一起选中 LRC。')
          .fontColor(DIM).fontSize(13).lineHeight(21).textAlign(TextAlign.Center)
      }.width('100%').height('100%').justifyContent(FlexAlign.Center).onClick(() => this.tapLyrics())
    }
  }

  @Builder
  private Queue() {
    List({ scroller: this.queueScroller }) {
      LazyForEach(this.playQueue, (row: LibraryRow, i: number) => {
        ListItem() { this.TrackRow(row, i, true) }
      }, (row: LibraryRow, i: number) => i + '/' + row.path)
    }.width('100%').height('100%').scrollBar(BarState.Off)
      .onAppear(() => {
        if (this.status) {
          this.queueScroller.scrollToIndex(this.status.track, false, ScrollAlign.CENTER);
        }
      })
  }

  private coverSize(): number {
    return Math.max(50, Math.min(this.paneWidth - 18, this.paneHeight - 62, 438));
  }

  @Builder
  private Cover() {
    Column() {
      Blank()
      Stack() {
        Image(this.details?.cover ?? this.poster(this.trackUri)).width('100%').height('100%')
          .objectFit(ImageFit.Cover).geometryTransition('playingCover').draggable(false)
        if (this.oldArt !== undefined) {
          Image(this.oldArt).width('100%').height('100%').objectFit(ImageFit.Cover).opacity(this.artAlpha)
        }
      }.width(this.coverSize()).height(this.coverSize()).borderRadius(22).clip(true)
        .border({ width: 0.8, color: '#32FFFFFF', radius: 22 })
        .shadow({ radius: 26, color: '#6A000000', offsetY: 12 })
        .scale({ x: this.status?.playIntent ? 1 : 0.956, y: this.status?.playIntent ? 1 : 0.956 })
        .animation({ duration: this.motion() ? 280 : 0, curve: Curve.EaseOut })
        .accessibilityText('展开歌词').onClick(() => this.openPanel('lyrics'))
      Blank()
      if (this.dynamic && !this.reduceMotion) {
        Pulse({ motionAllowed: this.foreground && this.screenOn && this.route === 'player' && this.panel === 'cover',
          playing: this.status?.playing === 1, tint: this.tint(), identity: this.trackUri, look: this.pulseLook })
      } else {
        Text(this.reduceMotion ? '已跟随系统减少动态效果' : '静态模式').height(50).fontSize(12).fontColor(MUTED)
      }
    }.width('100%').height('100%')
  }

  @Builder
  private PlayerHeader() {
    Row() {
      this.Tool(this.panel === 'cover' ? $r('app.media.ic_collapse') : $r('app.media.ic_close'),
        this.panel === 'cover' ? '返回曲库' : '返回封面', () => { this.onBackPress(); })
      Column({ space: 3 }) {
        Text(this.panel === 'chain' ? '音频链路' : this.panel === 'lyrics' ? this.details?.title || '同步歌词' :
          this.panel === 'queue' ? '播放队列' : this.status?.playing ? '正在播放' : this.status?.playIntent ? '正在打开' : '已暂停')
          .fontColor(TEXT).fontSize(15).fontWeight(FontWeight.Medium).letterSpacing(1)
          .maxLines(1).textOverflow({ overflow: TextOverflow.Ellipsis })
        Text(this.outputDevice ? this.sequence + '   ·   ' + this.outputDevice : this.sequence)
          .fontSize(11).fontColor(DIM).maxLines(1).textOverflow({ overflow: TextOverflow.Ellipsis })
      }.layoutWeight(1)
      this.Tool($r('app.media.ic_queue'), '播放队列', () => this.openPanel('queue'), this.panel === 'queue')
    }.width('100%').height(52)
  }

  @Builder
  private LyricTools() {
    Row({ space: 8 }) {
      if (this.aligning) {
        Text('听到哪一句，就点哪一句').fontSize(14).fontColor(TEXT).layoutWeight(1)
        Button('取消').fontColor(this.tint()).fontSize(14).backgroundColor('#19FFFFFF').height(38)
          .onClick(() => this.setAlignment(this.lyricOffset))
      } else {
        Button('对齐歌词').fontColor(this.tint()).fontSize(14).backgroundColor('#19FFFFFF').height(38)
          .enabled((this.status?.outputRate ?? 0) > 0)
          .onClick(() => { this.aligning = true; })
        Text('长按一句可跳转').fontSize(12).fontColor(MUTED).margin({ left: 4 })
        Blank()
        if (this.lyricOffset !== 0) {
          Text((this.lyricOffset > 0 ? '延后 ' : '提前 ') + (Math.abs(this.lyricOffset) / 1000).toFixed(2) + ' 秒')
            .fontSize(13).fontColor(DIM).maxLines(1).minFontSize(10).maxFontSize(13).flexShrink(1)
          Button('还原').fontColor(this.tint()).fontSize(14).backgroundColor(Color.Transparent).height(38)
            .onClick(() => this.setAlignment(0))
        }
      }
    }.width('100%').height(44)
  }

  @Builder
  private TrackTitle() {
    Column({ space: 5 }) {
      Text(this.details?.title || '正在打开音乐').fontColor(TEXT).fontSize(this.compact ? 22 : 26)
        .fontWeight(FontWeight.Bold).width('100%').maxLines(1).textOverflow({ overflow: TextOverflow.Ellipsis })
      Text(this.subtitle()).fontSize(15).fontColor(DIM).width('100%').maxLines(1)
        .textOverflow({ overflow: TextOverflow.Ellipsis })
      Row({ space: 7 }) {
        this.Icon(this.routeIcon(), 15, this.tint())
        Text(this.extension).fontColor(this.tint()).fontWeight(FontWeight.Bold).fontSize(11).letterSpacing(0.5)
        Divider().vertical(true).height(11).color('#54FFFFFF')
        Text(this.sourceText()).fontFamily('monospace').fontColor(this.tint()).fontSize(12).maxLines(1)
          .textOverflow({ overflow: TextOverflow.Ellipsis }).flexShrink(1)
        if (this.status?.direct === 2) {
          Text('直通可用').fontColor(this.tint()).fontSize(10)
            .border({ color: RULE, width: 0.7, radius: 4 }).padding({ left: 4, right: 4, top: 2, bottom: 2 })
        }
        if (this.spatial) {
          Text('空间音频').fontColor('#F0A986').fontSize(10)
            .border({ color: '#55F0A986', width: 0.7, radius: 4 }).padding({ left: 4, right: 4, top: 2, bottom: 2 })
        }
        if (compactRouteBadge(this.outputDevice)) {
          Text(compactRouteBadge(this.outputDevice)).fontColor(this.tint()).fontSize(10).fontFamily('monospace')
            .border({ color: RULE, width: 0.7, radius: 4 }).padding({ left: 4, right: 4, top: 2, bottom: 2 })
        }
        this.Icon(this.panel === 'chain' ? $r('app.media.ic_close') : $r('app.media.ic_arrow'), 12, this.tint())
      }.height(34).padding({ left: 12, right: 11 }).borderRadius(17).margin({ top: this.compact ? 0 : 5 })
        .backgroundColor(this.lens ? Color.Transparent : '#16FFFFFF').systemMaterial(this.lens)
        .accessibilityText('音频链路 ' + this.extension + ' ' + this.sourceText()).onClick(() => this.openPanel('chain'))
    }.width('100%').alignItems(HorizontalAlign.Start)
  }

  @Builder
  private Transport() {
    Column() {
      Slider({
        value: Math.min(this.shownPosition(), this.duration() || Math.max(1, this.shownPosition())),
        min: 0, max: this.duration() || Math.max(1, this.shownPosition()), step: 1
      }).trackColor('#3DFFFFFF').selectedColor(this.tint()).blockColor(this.tint())
        .trackThickness(this.dragging ? 6 : 4)
        .blockSize({ width: this.dragging ? 17 : 10, height: this.dragging ? 17 : 10 })
        .height(30).enabled(this.duration() > 0 && (this.status?.sourceRate ?? 0) > 0)
        .onChange((value: number, mode: SliderChangeMode) => {
          this.dragMs = value;
          this.dragging = mode === SliderChangeMode.Begin || mode === SliderChangeMode.Moving;
          if (mode === SliderChangeMode.End || mode === SliderChangeMode.Click) {
            this.seek(value);
          } else {
            this.syncLyrics();
          }
        })
      Row() {
        Text(stamp(this.shownPosition())).fontSize(12).fontColor(this.dragging ? this.tint() : DIM).fontFamily('monospace')
        Blank()
        Text(this.duration() ? stamp(this.duration()) : '—').fontSize(12).fontColor(DIM).fontFamily('monospace')
      }.width('100%')
      Row() {
        Button({ type: ButtonType.Normal }) {
          Column({ space: 2 }) {
            Image(this.status?.mode === PlayMode.Single ? $r('app.media.ic_single') :
              this.status?.mode === PlayMode.Shuffle ? $r('app.media.ic_shuffle') : $r('app.media.ic_sequence'))
              .width(22).height(22).fillColor(this.status?.mode ? this.tint() : DIM)
            Text(this.status?.mode === PlayMode.Single ? '重复' : this.status?.mode === PlayMode.Shuffle ? '随机' : '顺序')
              .fontSize(10).fontColor(this.status?.mode ? this.tint() : DIM)
          }
        }.width(46).height(46).padding(0).borderRadius(14).backgroundColor(Color.Transparent)
          .accessibilityText(modeName(this.status?.mode ?? 0) + '，切换至' + modeName(nextMode(this.status?.mode ?? 0)))
          .onClick(() => playback.command(Command.SetMode, nextMode(this.status?.mode ?? 0)))
        this.TransportIcon($r('app.media.ic_previous'), '上一首', () => playback.command(Command.Previous), 31, TEXT)
        this.PlayButton(this.compact ? 62 : 72)
        this.TransportIcon($r('app.media.ic_next'), '下一首', () => playback.command(Command.Next), 31, TEXT)
        this.TransportIcon($r('app.media.ic_lyrics'), '歌词', () => this.openPanel('lyrics'), 23,
          this.panel === 'lyrics' ? this.tint() : DIM)
      }.width('100%').justifyContent(FlexAlign.SpaceBetween).margin({ top: this.compact ? 6 : 15 })
    }.width('100%').padding({ top: this.compact ? 4 : 10 })
  }

  @Builder
  private PlayerView() {
    Column() {
      this.PlayerHeader()
      Stack() {
        if (this.panel === 'chain') {
          this.Chain()
        } else if (this.panel === 'lyrics') {
          this.Lyrics()
        } else if (this.panel === 'queue') {
          this.Queue()
        } else {
          this.Cover()
        }
      }.width('100%').layoutWeight(1).margin({ top: 9, bottom: this.panel === 'cover' ? 0 : 15 })
        .onAreaChange((_oldArea: Area, area: Area) => {
          this.paneWidth = Number(area.width);
          this.paneHeight = Number(area.height);
        })
      if (this.status?.focusLost) {
        Text('其他应用正在播放声音，已暂停').fontColor('#FFB19A').fontSize(13)
          .maxLines(2).width('100%').margin({ bottom: 8 })
      } else if (this.status?.error && !this.status?.running) {
        // Playback stopped on a problem; the prompt has gone, keep the reason.
        Text(this.lastProblem || '无法继续播放').fontColor('#FFB19A').fontSize(13)
          .maxLines(2).width('100%').margin({ bottom: 8 })
      }
      if (this.panel === 'lyrics' && this.details?.lyrics.length) {
        this.LyricTools()
      } else {
        this.TrackTitle()
      }
      this.Transport()
    }.width('100%').height('100%').padding({ left: 24, right: 24, top: 10, bottom: this.compact ? 16 : 28 })
      .onAreaChange((_oldArea: Area, area: Area) => { this.compact = Number(area.height) < 670; })
  }

  build() {
    Column() {
      if (this.route === 'player') {
        this.PlayerView()
      } else {
        this.LibraryView()
      }
    }.width('100%').height('100%').backgroundColor(BACK)
      .linearGradient({ angle: 180, colors: [
        [this.route === 'player' ? this.details?.ambient ?? '#13232D' : '#101D27', 0],
        [BACK, 0.83]
      ] })
  }
}
