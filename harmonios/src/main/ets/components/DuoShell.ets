import {
  DUO_INNER_DISPLAY,
  DUO_OUTER_DISPLAY,
  DUO_POSTURE_EXPANDED,
  DUO_POSTURE_FOLDED,
  DUO_POSTURE_HALF_FOLDED,
  computeDuoViewport,
} from '../model/DuoHostBridge';

export interface DuoStageMetrics {
  stageW: number;
  stageH: number;
  bootW: number;
  bootH: number;
  bootOuterR: number;
  bootHingeR: number;
}

@Component
export struct DuoShell {
  @Prop hingeAngle: number = 0;
  @Prop posture: number = DUO_POSTURE_FOLDED;
  @Prop frameLandscape: boolean = false;
  @Prop initialContainerWidthVp: number = 428;
  @Prop initialContainerHeightVp: number = 926;
  @Prop firstFramePresented: boolean = false;
  @Prop bootPhaseText: string = '正在加载系统内核…';
  @Prop bootErrorText: string = '';
  @Prop elapsedText: string = '0 ms';

  onAnimateHingeTo: (targetAngle: number, targetPosture?: number) => void = () => {};
  onSliderHingeChange: (angle: number) => void = () => {};
  onHaptic: (strong: boolean) => void = () => {};
  @BuilderParam screenContent: () => void = this.defaultScreenContent;

  @State private controlsExpanded: boolean = false;
  @State private containerWidthVp: number = 428;
  @State private containerHeightVp: number = 926;

  @Builder
  private defaultScreenContent() {}

  aboutToAppear(): void {
    if (this.initialContainerWidthVp > 0) {
      this.containerWidthVp = this.initialContainerWidthVp;
    }
    if (this.initialContainerHeightVp > 0) {
      this.containerHeightVp = this.initialContainerHeightVp;
    }
  }

  private isHostLandscape(): boolean {
    return this.containerWidthVp > this.containerHeightVp;
  }

  private computeMetrics(): DuoStageMetrics {
    const landscape = this.isHostLandscape();
    const reserveTopVp = landscape ? 12 : 24;
    const reserveBottomVp = landscape ? 12 : 86;
    const reserveRightVp = landscape ? 78 : 0;
    const stageW = Math.max(160, this.containerWidthVp - reserveRightVp);
    const stageH = Math.max(200, this.containerHeightVp - reserveTopVp - reserveBottomVp);
    const fitW = Math.max(120, stageW * 0.88);
    const fitH = Math.max(160, stageH * 0.88);
    const isFolded = this.hingeAngle <= 2;
    const targetW = isFolded ? DUO_OUTER_DISPLAY.width : DUO_INNER_DISPLAY.width;
    const targetH = isFolded ? DUO_OUTER_DISPLAY.height : DUO_INNER_DISPLAY.height;
    const bootFit = computeDuoViewport(fitW, fitH, targetW, targetH);
    const vpPerPt = bootFit.scale * 3;
    const bootOuterR = Math.max(16, Math.min(44, 55 * vpPerPt));
    const bootHingeR = isFolded ? Math.max(4, Math.min(10, 8 * vpPerPt)) : bootOuterR;
    return {
      stageW,
      stageH,
      bootW: bootFit.width,
      bootH: bootFit.height,
      bootOuterR,
      bootHingeR,
    };
  }

  @Builder
  private bootPlaceholder() {
    if (!this.firstFramePresented) {
      Stack({ alignContent: Alignment.Center }) {
        Column({ space: 12 }) {
          if (this.bootErrorText.length === 0) {
            LoadingProgress()
              .width(34)
              .height(34)
              .color('#FFFFFF')
            Text(this.bootPhaseText)
              .fontSize(13)
              .fontColor('#B8B9C4')
              .textAlign(TextAlign.Center)
              .padding({ left: 20, right: 20 })
            Text(this.elapsedText)
              .fontSize(11)
              .fontColor('#6E707D')
          } else {
            Text('iPhone Duo')
              .fontSize(18)
              .fontWeight(FontWeight.Medium)
              .fontColor('#FFFFFF')
            Text(this.bootErrorText)
              .fontSize(12)
              .fontColor('#FF6B6B')
              .textAlign(TextAlign.Center)
              .padding({ left: 20, right: 20 })
          }
        }
      }
      .width(this.computeMetrics().bootW)
      .height(this.computeMetrics().bootH)
      .backgroundColor('#050507')
      .borderRadius({
        topLeft: this.computeMetrics().bootHingeR,
        bottomLeft: this.computeMetrics().bootHingeR,
        topRight: this.computeMetrics().bootOuterR,
        bottomRight: this.computeMetrics().bootOuterR,
      })
      .border({ width: 2.5, color: '#46484E' })
      .shadow({ radius: 32, color: '#AA000000', offsetX: 0, offsetY: 14 })
      .hitTestBehavior(HitTestMode.None)
    }
  }

  @Builder
  private quickPostureButton(label: string, angle: number, targetPosture: number) {
    Button(label)
      .height(28)
      .fontSize(11.5)
      .fontWeight(this.posture === targetPosture && Math.abs(this.hingeAngle - angle) < 8
        ? FontWeight.Medium
        : FontWeight.Normal)
      .fontColor(this.posture === targetPosture && Math.abs(this.hingeAngle - angle) < 8
        ? '#FFFFFF'
        : '#BFC2CE')
      .backgroundColor(this.posture === targetPosture && Math.abs(this.hingeAngle - angle) < 8
        ? '#3A58A6'
        : '#00000000')
      .borderRadius(999)
      .padding({ left: 12, right: 12 })
      .onClick(() => {
        this.onAnimateHingeTo(angle, targetPosture);
      })
  }

  build() {
    // Exact Xcode DeviceHub canvas backdrop (#1B1A23) matching DuoFoldRenderer ClearColor.
    // Anchor the posture pill strictly to the short edge of the host screen:
    // bottom edge in portrait, right short edge in landscape.
    Stack({ alignContent: this.isHostLandscape() ? Alignment.End : Alignment.Bottom }) {
      Column()
        .width('100%')
        .height('100%')
        .backgroundColor('#1B1A23')

      // Persistent full-stage XComponent: never resizes during fold/unfold so Vulkan
      // swapchain never recreates and the GPU 3D Case renders at locked 60-120fps.
      Row() {
        Column() {
          Stack({ alignContent: Alignment.Center }) {
            this.screenContent()
            this.bootPlaceholder()
          }
          .width(this.computeMetrics().stageW)
          .height(this.computeMetrics().stageH)
          .margin({ top: this.isHostLandscape() ? 12 : 24 })
        }
        .width(this.computeMetrics().stageW)
        .height('100%')
        .alignItems(HorizontalAlign.Center)
      }
      .width('100%')
      .height('100%')
      .justifyContent(this.isHostLandscape() ? FlexAlign.Start : FlexAlign.Center)

      // Xcode DeviceHub-style floating translucent posture pill anchored to the short edge
      if (this.isHostLandscape()) {
        Row({ space: 8 }) {
          if (this.controlsExpanded) {
            Column({ space: 6 }) {
              Text(`${Math.round(this.hingeAngle)}°`)
                .fontSize(10.5)
                .fontWeight(FontWeight.Medium)
                .fontColor('#E5E7EE')
              Slider({
                value: this.hingeAngle,
                min: 0,
                max: 180,
                step: 1,
                style: SliderStyle.OutSet,
                direction: Axis.Vertical,
                reverse: true,
              })
                .height(Math.min(180, Math.max(100, this.containerHeightVp - 120)))
                .trackColor('#353644')
                .selectedColor('#4A70D6')
                .blockColor('#FFFFFF')
                .onChange((value: number, _mode: SliderChangeMode) => {
                  this.onSliderHingeChange(value);
                })
              Text('0°')
                .fontSize(10)
                .fontColor('#8A8D9B')
            }
            .padding({ left: 6, right: 2, top: 8, bottom: 8 })
            .alignItems(HorizontalAlign.Center)
          }

          Column({ space: 4 }) {
            this.quickPostureButton('闭合', 0, DUO_POSTURE_FOLDED)
            this.quickPostureButton('半折', 90, DUO_POSTURE_HALF_FOLDED)
            this.quickPostureButton('展开', 180, DUO_POSTURE_EXPANDED)

            Divider()
              .vertical(false)
              .width(24)
              .color('#2EFFFFFF')
              .margin({ top: 3, bottom: 3 })

            Button(this.controlsExpanded ? '收起' : `${Math.round(this.hingeAngle)}°`)
              .height(28)
              .fontSize(11)
              .fontColor('#D4D8E4')
              .backgroundColor(this.controlsExpanded ? '#2C3040' : '#00000000')
              .borderRadius(999)
              .padding({ left: 10, right: 10 })
              .onClick(() => {
                animateTo({ duration: 200, curve: Curve.EaseOut }, () => {
                  this.controlsExpanded = !this.controlsExpanded;
                });
                this.onHaptic(false);
              })
          }
          .alignItems(HorizontalAlign.Center)
        }
        .padding({ left: 5, right: 5, top: 6, bottom: 6 })
        .borderRadius(28)
        .backgroundColor('#D9242530')
        .border({ width: 0.75, color: '#2EFFFFFF' })
        .shadow({ radius: 22, color: '#80000000', offsetX: 0, offsetY: 8 })
        .margin({ right: 14 })
      } else {
        Column({ space: 8 }) {
          if (this.controlsExpanded) {
            Row({ space: 10 }) {
              Text('0°')
                .fontSize(10.5)
                .fontColor('#8A8D9B')
              Slider({
                value: this.hingeAngle,
                min: 0,
                max: 180,
                step: 1,
                style: SliderStyle.OutSet,
              })
                .layoutWeight(1)
                .trackColor('#353644')
                .selectedColor('#4A70D6')
                .blockColor('#FFFFFF')
                .onChange((value: number, _mode: SliderChangeMode) => {
                  this.onSliderHingeChange(value);
                })
              Text(`${Math.round(this.hingeAngle)}°`)
                .fontSize(10.5)
                .fontWeight(FontWeight.Medium)
                .fontColor('#E5E7EE')
                .width(32)
                .textAlign(TextAlign.End)
            }
            .width('100%')
            .padding({ left: 8, right: 8 })
            .alignItems(VerticalAlign.Center)
          }

          Row({ space: 2 }) {
            this.quickPostureButton('闭合', 0, DUO_POSTURE_FOLDED)
            this.quickPostureButton('半折', 90, DUO_POSTURE_HALF_FOLDED)
            this.quickPostureButton('展开', 180, DUO_POSTURE_EXPANDED)

            Divider()
              .vertical(true)
              .height(16)
              .color('#2EFFFFFF')
              .margin({ left: 4, right: 4 })

            Button(this.controlsExpanded ? '收起' : `${Math.round(this.hingeAngle)}°`)
              .height(28)
              .fontSize(11)
              .fontColor('#D4D8E4')
              .backgroundColor(this.controlsExpanded ? '#2C3040' : '#00000000')
              .borderRadius(999)
              .padding({ left: 10, right: 10 })
              .onClick(() => {
                animateTo({ duration: 200, curve: Curve.EaseOut }, () => {
                  this.controlsExpanded = !this.controlsExpanded;
                });
                this.onHaptic(false);
              })
          }
          .alignItems(VerticalAlign.Center)
        }
        .padding({ left: 6, right: 6, top: this.controlsExpanded ? 8 : 5, bottom: 5 })
        .width(this.controlsExpanded ? Math.min(340, this.containerWidthVp - 24) : undefined)
        .borderRadius(999)
        .backgroundColor('#D9242530')
        .border({ width: 0.75, color: '#2EFFFFFF' })
        .shadow({ radius: 22, color: '#80000000', offsetX: 0, offsetY: 8 })
        .margin({ bottom: 24 })
      }
    }
    .width('100%')
    .height('100%')
    .backgroundColor('#1B1A23')
    .onAreaChange((_oldArea: Area, newArea: Area) => {
      const w = Number(newArea.width);
      const h = Number(newArea.height);
      if (w > 0 && h > 0) {
        this.containerWidthVp = w;
        this.containerHeightVp = h;
      }
    })
    .expandSafeArea([SafeAreaType.SYSTEM, SafeAreaType.CUTOUT],
      [SafeAreaEdge.TOP, SafeAreaEdge.BOTTOM, SafeAreaEdge.START, SafeAreaEdge.END])
  }
}
