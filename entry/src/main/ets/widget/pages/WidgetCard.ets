const card = new LocalStorage();

@Entry(card)
@Component
struct WidgetCard {
  @LocalStorageProp('title') title: string = 'qyplayer';
  @LocalStorageProp('artist') artist: string = '选一首歌开始';
  @LocalStorageProp('playing') @Watch('settle') playing: boolean = false;
  @LocalStorageProp('coverName') coverName: string = '';
  @LocalStorageProp('accent') accent: string = '#F5C793';
  @LocalStorageProp('ambient') ambient: string = '#27262C';
  @LocalStorageProp('line') line: string = '';
  @LocalStorageProp('next') next: string = '';
  /** Lyrics instead of the title, switched on the card itself. */
  @State lyrics: boolean = false;
  /** The play button flips at once; the app's next update settles it. */
  @State flipped: boolean = false;

  settle(): void {
    this.flipped = false;
  }

  private shownPlaying(): boolean {
    return this.playing !== this.flipped;
  }

  private call(method: string): void {
    postCardAction(this, { action: 'call', abilityName: 'EntryAbility', params: { method: method } });
  }

  @Builder
  Control(icon: Resource, label: string, method: string) {
    Button({ type: ButtonType.Circle }) {
      Image(icon).width(18).height(18).fillColor('#F2F0EB')
    }.width(36).height(36).backgroundColor('#1FFFFFFF').accessibilityText(label)
      .onClick(() => this.call(method))
  }

  @Builder
  Words() {
    if (this.lyrics) {
      Column({ space: 4 }) {
        Text(this.line.length > 0 ? this.line : (this.title + '  ·  暂无歌词'))
          .fontSize(15).fontWeight(FontWeight.Medium).fontColor(this.accent)
          .maxLines(2).textOverflow({ overflow: TextOverflow.Ellipsis })
        if (this.next.length > 0) {
          Text(this.next).fontSize(12).fontColor('#99FFFFFF')
            .maxLines(1).textOverflow({ overflow: TextOverflow.Ellipsis })
        }
      }.alignItems(HorizontalAlign.Start).layoutWeight(1)
    } else {
      Column({ space: 4 }) {
        Text(this.title).fontSize(16).fontWeight(FontWeight.Bold).fontColor('#F8F6F1')
          .maxLines(1).textOverflow({ overflow: TextOverflow.Ellipsis })
        Text(this.artist).fontSize(12).fontColor('#B3FFFFFF')
          .maxLines(1).textOverflow({ overflow: TextOverflow.Ellipsis })
      }.alignItems(HorizontalAlign.Start).layoutWeight(1)
    }
  }

  build() {
    Row({ space: 14 }) {
      Image(this.coverName.length > 0 ? 'memory://' + this.coverName : $r('app.media.app_icon'))
        .height('100%').aspectRatio(1).borderRadius(16).objectFit(ImageFit.Cover)
        .shadow({ radius: 12, color: '#66000000', offsetY: 4 })
      Column() {
        Row({ space: 8 }) {
          this.Words()
          Button({ type: ButtonType.Circle }) {
            Image($r('app.media.ic_lyrics')).width(16).height(16)
              .fillColor(this.lyrics ? '#101115' : '#CCFFFFFF')
          }.width(28).height(28).backgroundColor(this.lyrics ? this.accent : '#1AFFFFFF')
            .accessibilityText(this.lyrics ? '显示歌名' : '显示歌词')
            .onClick(() => { this.lyrics = !this.lyrics; })
        }.width('100%').alignItems(VerticalAlign.Top)
        Blank()
        Row() {
          this.Control($r('app.media.ic_previous'), '上一首', 'previous')
          Button({ type: ButtonType.Circle }) {
            Image(this.shownPlaying() ? $r('app.media.ic_pause') : $r('app.media.ic_play'))
              .width(20).height(20).fillColor('#101115')
          }.width(44).height(44).backgroundColor(this.accent)
            .accessibilityText(this.shownPlaying() ? '暂停' : '播放')
            .onClick(() => {
              this.flipped = !this.flipped;
              this.call('toggle');
            })
          this.Control($r('app.media.ic_next'), '下一首', 'next')
        }.width('100%').justifyContent(FlexAlign.SpaceBetween)
      }.layoutWeight(1).height('100%')
    }
    .width('100%').height('100%').padding(12)
    .linearGradient({ angle: 120, colors: [[this.ambient, 0], ['#141518', 1]] })
    .onClick(() => {
      postCardAction(this, { action: 'router', abilityName: 'EntryAbility' });
    })
  }
}
