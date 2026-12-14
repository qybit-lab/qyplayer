const card = new LocalStorage();

@Entry(card)
@Component
struct WidgetCard {
  @LocalStorageProp('title') title: string = 'qyplayer';
  @LocalStorageProp('artist') artist: string = '选一首歌开始';
  @LocalStorageProp('playing') playing: boolean = false;
  @LocalStorageProp('coverName') coverName: string = '';

  private call(method: string): void {
    postCardAction(this, { action: 'call', abilityName: 'EntryAbility', params: { method: method } });
  }

  @Builder
  Control(icon: Resource, label: string, method: string, main: boolean) {
    Button({ type: ButtonType.Circle }) {
      Image(icon).width(main ? 20 : 18).height(main ? 20 : 18).fillColor(main ? '#101115' : '#F8F6F1')
    }.width(main ? 40 : 36).height(main ? 40 : 36)
      .backgroundColor(main ? '#F5C793' : '#22FFFFFF')
      .accessibilityText(label)
      .onClick(() => this.call(method))
  }

  build() {
    Row({ space: 12 }) {
      Image(this.coverName.length > 0 ? 'memory://' + this.coverName : $r('app.media.app_icon'))
        .width(72).height(72).borderRadius(14).objectFit(ImageFit.Cover)
      Column({ space: 8 }) {
        Column({ space: 3 }) {
          Text(this.title).fontSize(15).fontWeight(FontWeight.Medium).fontColor('#F8F6F1')
            .maxLines(1).textOverflow({ overflow: TextOverflow.Ellipsis })
          Text(this.artist).fontSize(12).fontColor('#B5B5BE')
            .maxLines(1).textOverflow({ overflow: TextOverflow.Ellipsis })
        }.alignItems(HorizontalAlign.Start).width('100%')
        Row({ space: 10 }) {
          this.Control($r('app.media.ic_previous'), '上一首', 'previous', false)
          this.Control(this.playing ? $r('app.media.ic_pause') : $r('app.media.ic_play'),
            this.playing ? '暂停' : '播放', 'toggle', true)
          this.Control($r('app.media.ic_next'), '下一首', 'next', false)
        }
      }.layoutWeight(1).alignItems(HorizontalAlign.Start)
    }
    .width('100%').height('100%').padding(14).backgroundColor('#1A1B20')
    .onClick(() => {
      postCardAction(this, { action: 'router', abilityName: 'EntryAbility' });
    })
  }
}
