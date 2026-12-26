@Component
export struct PhoneShell {
  @Prop firstFramePresented: boolean = false;
  @Prop bootPhaseText: string = '正在加载系统内核…';
  @Prop bootDetailText: string = '';
  @Prop bootErrorText: string = '';
  @Prop elapsedText: string = '0 ms';
  @Prop fitBootPanel: boolean = false;
  @Prop fitViewportWidth: number = 0;
  @Prop fitViewportHeight: number = 0;

  onContainerAreaChange: (width: number, height: number) => void = () => {};

  @BuilderParam screenContent: () => void = this.defaultScreenContent;

  @Builder
  private defaultScreenContent() {}

  build() {
    Stack({ alignContent: Alignment.Center }) {
      if (this.fitBootPanel && this.fitViewportWidth > 0 && this.fitViewportHeight > 0) {
        Stack({ alignContent: Alignment.Center }) {
          this.screenContent()
        }
        .width(this.fitViewportWidth)
        .height(this.fitViewportHeight)
        .clip(true)
      } else {
        this.screenContent()
      }

      if (!this.firstFramePresented) {
        Column({ space: 14 }) {
          if (this.bootErrorText.length === 0) {
            LoadingProgress()
              .width(40)
              .height(40)
              .color('#FFFFFF')
            Text(this.bootPhaseText)
              .fontSize(14)
              .fontColor('#B8B8C0')
              .textAlign(TextAlign.Center)
            if (this.bootDetailText.length > 0) {
              Text(this.bootDetailText)
                .fontSize(12)
                .fontColor('#787882')
                .textAlign(TextAlign.Center)
            }
            Text(this.elapsedText)
              .fontSize(12)
              .fontColor('#6E6E77')
              .margin({ top: 6 })
          } else {
            Text('系统模拟器')
              .fontSize(20)
              .fontWeight(FontWeight.Medium)
              .fontColor('#FFFFFF')
            Text(this.bootErrorText)
              .fontSize(14)
              .fontColor('#FF6B6B')
              .textAlign(TextAlign.Center)
              .padding({ left: 28, right: 28 })
          }
        }
        .hitTestBehavior(HitTestMode.None)
      }
    }
    .width('100%')
    .height('100%')
    .backgroundColor('#000000')
    .onAreaChange((_old: Area, area: Area) => {
      const w = Number(area.width);
      const h = Number(area.height);
      if (Number.isFinite(w) && Number.isFinite(h) && w > 0 && h > 0) {
        this.onContainerAreaChange(w, h);
      }
    })
    .expandSafeArea([SafeAreaType.SYSTEM, SafeAreaType.CUTOUT],
      [SafeAreaEdge.TOP, SafeAreaEdge.BOTTOM, SafeAreaEdge.START, SafeAreaEdge.END])
  }
}
