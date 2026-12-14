const card = new LocalStorage();

// 2×4: a small cover with the three controls under it on the left; the song
// and its lyrics on the right. Colours: 霁青 accent on a 青黛 backdrop tinted
// by the cover.
@Entry(card)
@Component
struct WidgetCard {
  @LocalStorageProp('title') title: string = 'qyplayer';
  @LocalStorageProp('artist') artist: string = '选一首歌开始';
  @LocalStorageProp('playing') @Watch('settle') playing: boolean = false;
  @LocalStorageProp('coverName') coverName: string = '';
  @LocalStorageProp('ambient') ambient: string = '#13232D';
  @LocalStorageProp('line') line: string = '';
  @LocalStorageProp('next') next: string = '';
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
      Image(icon).width(15).height(15).fillColor('#D6ECF0')
    }.width(30).height(30).backgroundColor('#1AD6ECF0').accessibilityText(label)
      .onClick(() => this.call(method))
  }

  build() {
    Row({ space: 14 }) {
      Column({ space: 8 }) {
        Image(this.coverName.length > 0 ? 'memory://' + this.coverName : $r('app.media.app_icon'))
          .width(64).height(64).borderRadius(14).objectFit(ImageFit.Cover)
          .border({ width: 0.6, color: '#3363BBD0', radius: 14 })
        Row({ space: 6 }) {
          this.Control($r('app.media.ic_previous'), '上一首', 'previous')
          Button({ type: ButtonType.Circle }) {
            Image(this.shownPlaying() ? $r('app.media.ic_pause') : $r('app.media.ic_play'))
              .width(15).height(15).fillColor('#0B1620')
          }.width(30).height(30).backgroundColor('#63BBD0')
            .accessibilityText(this.shownPlaying() ? '暂停' : '播放')
            .onClick(() => {
              this.flipped = !this.flipped;
              this.call('toggle');
            })
          this.Control($r('app.media.ic_next'), '下一首', 'next')
        }
      }.width(102).alignItems(HorizontalAlign.Center)

      Column({ space: 6 }) {
        Text(this.line.length > 0 ? this.title : this.artist)
          .fontSize(11).fontColor('#A9BEC8').letterSpacing(0.5)
          .maxLines(1).textOverflow({ overflow: TextOverflow.Ellipsis })
        Text(this.line.length > 0 ? this.line : this.title)
          .fontSize(16).fontWeight(FontWeight.Medium).fontColor('#EEF6F8').lineHeight(22)
          .maxLines(3).textOverflow({ overflow: TextOverflow.Ellipsis })
        if (this.next.length > 0) {
          Text(this.next).fontSize(12).fontColor('#7F96A2')
            .maxLines(1).textOverflow({ overflow: TextOverflow.Ellipsis })
        }
      }.layoutWeight(1).height('100%').alignItems(HorizontalAlign.Start).justifyContent(FlexAlign.Center)
    }
    .width('100%').height('100%').padding({ left: 12, right: 14, top: 12, bottom: 12 })
    .linearGradient({ angle: 125, colors: [[this.ambient, 0], ['#0A141C', 0.75]] })
    .onClick(() => {
      postCardAction(this, { action: 'router', abilityName: 'EntryAbility' });
    })
  }
}
