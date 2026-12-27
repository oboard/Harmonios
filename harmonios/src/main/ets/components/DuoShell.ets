import {
  DUO_INNER_DISPLAY,
  DUO_OUTER_DISPLAY,
  DUO_POSTURE_EXPANDED,
  DUO_POSTURE_FOLDED,
  DUO_POSTURE_HALF_FOLDED,
  computeDuoViewport,
} from '../model/DuoHostBridge';

export interface DuoFrameLayout {
  stageW: number;
  stageH: number;
  baseW: number;
  baseH: number;
  spineX: number;
  baseY: number;
  foldDeg: number;
  leftProjW: number;
  outerR: number;
  hingeR: number;
  bezelW: number;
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
  @State private showBezel: boolean = true;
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

  private computeLayout(): DuoFrameLayout {
    const reserveTopVp = 36;
    const reserveBottomVp = this.controlsExpanded ? 148 : 88;
    const padX = this.showBezel ? 20 : 4;
    const stageW = Math.max(120, this.containerWidthVp - padX * 2);
    const stageH = Math.max(160, this.containerHeightVp - reserveTopVp - reserveBottomVp);
    const bezelW = this.showBezel ? 2.5 : 0;
    const fitW = Math.max(100, stageW - bezelW * 2 - (this.showBezel ? 8 : 0));
    const fitH = Math.max(140, stageH - bezelW * 2 - (this.showBezel ? 8 : 0));

    // Both folded and unfolded states use contain box fit inside the stage.
    // Match the unfolded chassis aspect ratio to the guest inner frame orientation
    // so a portrait 2007x2853 inner framebuffer is never stretched across a 2853x2007 box.
    const closedFit = computeDuoViewport(fitW, fitH, DUO_OUTER_DISPLAY.width, DUO_OUTER_DISPLAY.height);
    const openW = this.frameLandscape ? DUO_INNER_DISPLAY.width : DUO_INNER_DISPLAY.height;
    const openH = this.frameLandscape ? DUO_INNER_DISPLAY.height : DUO_INNER_DISPLAY.width;
    const openFit = computeDuoViewport(fitW, fitH, openW, openH);

    // Drive ALL visual geometry strictly from the continuous angle [0, 180]
    // so there is NEVER a discrete jump at the 30° posture threshold.
    const t = Math.max(0, Math.min(1, this.hingeAngle / 180));
    const openHalfW = openFit.width / 2;

    // As the device unfolds (t: 0 -> 1):
    // - right page smoothly scales from contained outer box to half of contained open box
    // - spineX smoothly glides rightward from the centered closed left edge to stageW / 2
    const baseW = closedFit.width + (openHalfW - closedFit.width) * t;
    const baseH = closedFit.height + (openFit.height - closedFit.height) * t;
    const closedSpineX = (stageW - closedFit.width) / 2;
    const openSpineX = stageW / 2;
    const spineX = closedSpineX + (openSpineX - closedSpineX) * t;
    const baseY = (stageH - baseH) / 2;

    const foldDeg = Math.max(0, Math.min(180, 180 - this.hingeAngle));
    const leftProjW = baseW * Math.max(0, Math.cos((foldDeg * Math.PI) / 180));

    const openScale = openFit.scale * 3;
    const closedScale = closedFit.scale * 3;
    const vpPerPt = closedScale + (openScale - closedScale) * t;
    const outerR = this.showBezel ? Math.max(14, Math.min(48, 55 * vpPerPt)) : 0;
    const hingeBlend = Math.max(0, 1 - t * 6); // smoothly vanishes over 0°..30°
    const hingeR = this.showBezel ? Math.max(0, Math.min(12, 8 * closedScale) * hingeBlend) : 0;

    return {
      stageW,
      stageH,
      baseW,
      baseH,
      spineX,
      baseY,
      foldDeg,
      leftProjW,
      outerR,
      hingeR,
      bezelW,
    };
  }

  private creaseOpacity(): number {
    if (this.hingeAngle <= 0.5 || this.hingeAngle >= 179.5) {
      return 0;
    }
    const fold = Math.max(0, Math.min(180, 180 - this.hingeAngle));
    return Math.max(0, Math.min(0.85, Math.sin((fold * Math.PI) / 180) * 0.85));
  }

  @Builder
  private bootOverlay() {
    if (!this.firstFramePresented) {
      Column({ space: 12 }) {
        if (this.bootErrorText.length === 0) {
          LoadingProgress()
            .width(36)
            .height(36)
            .color('#FFFFFF')
          Text(this.bootPhaseText)
            .fontSize(13)
            .fontColor('#B8B8C0')
            .textAlign(TextAlign.Center)
            .padding({ left: 20, right: 20 })
          Text(this.elapsedText)
            .fontSize(11)
            .fontColor('#6E6E77')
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
        ? '#0B0C0F'
        : '#E5E7EE')
      .backgroundColor(this.posture === targetPosture && Math.abs(this.hingeAngle - angle) < 8
        ? '#F2F4F8'
        : '#00000000')
      .borderRadius(999)
      .padding({ left: 11, right: 11 })
      .onClick(() => {
        this.onAnimateHingeTo(angle, targetPosture);
      })
  }

  @Builder
  private duoStage() {
    // Single-source-of-truth book-fold stage:
    // Read this.computeLayout() directly inside the builder (no plain-object parameter)
    // so ArkUI reliably tracks @Prop/@State changes on every frame during animation and slider drags.
    Stack({ alignContent: Alignment.TopStart }) {
      // 1. Soft studio drop shadow beneath the active visible footprint
      if (this.showBezel) {
        Row()
          .width(this.computeLayout().baseW + this.computeLayout().leftProjW)
          .height(this.computeLayout().baseH)
          .borderRadius({
            topLeft: this.hingeAngle <= 0.5
              ? this.computeLayout().hingeR
              : (this.hingeAngle >= 178 ? this.computeLayout().outerR : 0),
            bottomLeft: this.hingeAngle <= 0.5
              ? this.computeLayout().hingeR
              : (this.hingeAngle >= 178 ? this.computeLayout().outerR : 0),
            topRight: this.computeLayout().outerR,
            bottomRight: this.computeLayout().outerR,
          })
          .backgroundColor('#000000')
          .shadow({ radius: 36, color: '#CC000000', offsetX: 0, offsetY: 16 })
          .position({
            x: this.computeLayout().spineX - this.computeLayout().leftProjW,
            y: this.computeLayout().baseY,
          })
          .hitTestBehavior(HitTestMode.None)
      }

      // 2. Single persistent XComponent screen surface (never destroyed on posture switch).
      //    Right edge stays pinned to spineX + baseW; left edge clips smoothly at spineX - leftProjW.
      Stack({ alignContent: Alignment.End }) {
        Stack({ alignContent: Alignment.Center }) {
          this.screenContent()

          Stack({ alignContent: Alignment.Center }) {
            this.bootOverlay()
          }
          .width('100%')
          .height('100%')
          .hitTestBehavior(HitTestMode.None)
        }
        .width(this.hingeAngle <= 1
          ? this.computeLayout().baseW
          : this.computeLayout().baseW * 2)
        .height(this.computeLayout().baseH)
      }
      .width(this.computeLayout().baseW + this.computeLayout().leftProjW)
      .height(this.computeLayout().baseH)
      .borderRadius({
        topLeft: this.hingeAngle <= 0.5
          ? this.computeLayout().hingeR
          : (this.hingeAngle >= 178 ? this.computeLayout().outerR : 0),
        bottomLeft: this.hingeAngle <= 0.5
          ? this.computeLayout().hingeR
          : (this.hingeAngle >= 178 ? this.computeLayout().outerR : 0),
        topRight: this.computeLayout().outerR,
        bottomRight: this.computeLayout().outerR,
      })
      .clip(true)
      .backgroundColor('#000000')
      .position({
        x: this.computeLayout().spineX - this.computeLayout().leftProjW,
        y: this.computeLayout().baseY,
      })

      // 2b. Left-half progressive folding shadow & crease vignette that sweeps with leftProjW
      if (this.computeLayout().leftProjW > 2 && this.computeLayout().foldDeg > 0.5) {
        Row()
          .width(this.computeLayout().leftProjW)
          .height(this.computeLayout().baseH)
          .linearGradient({
            angle: 90,
            colors: [
              ['#68000000', 0.0],
              ['#1A000000', 0.35],
              ['#00000000', 0.72],
              ['#4D000000', 1.0],
            ],
          })
          .opacity(Math.min(1, this.computeLayout().foldDeg / 75))
          .position({
            x: this.computeLayout().spineX - this.computeLayout().leftProjW,
            y: this.computeLayout().baseY,
          })
          .hitTestBehavior(HitTestMode.None)
      }

      // 3. Right-half titanium bezel overlay (exact same x/y/width/height as right half)
      if (this.showBezel) {
        Row()
          .width(this.computeLayout().baseW)
          .height(this.computeLayout().baseH)
          .borderRadius({
            topLeft: this.computeLayout().hingeR,
            bottomLeft: this.computeLayout().hingeR,
            topRight: this.computeLayout().outerR,
            bottomRight: this.computeLayout().outerR,
          })
          .border(this.hingeAngle <= 0.5
            ? { width: this.computeLayout().bezelW, color: '#7D8496' }
            : {
                width: {
                  top: this.computeLayout().bezelW,
                  right: this.computeLayout().bezelW,
                  bottom: this.computeLayout().bezelW,
                  left: 0,
                },
                color: '#7D8496',
              })
          .position({ x: this.computeLayout().spineX, y: this.computeLayout().baseY })
          .hitTestBehavior(HitTestMode.None)
      }

      // 4. Left-half rigid cardboard leaf (exact same baseY/baseW/baseH, right edge == spineX).
      //    Hinged at centerX: '100%' so the seam never separates at any angle.
      //    Continuous angle [0°, 180°] with translucent fade near closed so the outer screen
      //    remains continuously visible instead of being abruptly covered by a black slab.
      if (this.hingeAngle > 0.5) {
        Stack() {
          if (this.computeLayout().foldDeg > 0.5 && this.computeLayout().foldDeg <= 90) {
            // Inner face lifting toward viewer: glass sheen + subtle edge depth
            Row()
              .width('100%')
              .height('100%')
              .borderRadius({
                topLeft: this.computeLayout().outerR,
                bottomLeft: this.computeLayout().outerR,
                topRight: 0,
                bottomRight: 0,
              })
              .linearGradient({
                angle: 90,
                colors: [
                  ['#58000000', 0.0],
                  ['#24000000', 0.50],
                  ['#14FFFFFF', 0.88],
                  ['#58000000', 1.0],
                ],
              })
              .opacity(Math.min(1, this.computeLayout().foldDeg / 90))
          } else if (this.computeLayout().foldDeg > 90) {
            // Outer flap closing down onto right half: semi-translucent tinted glass that
            // fades smoothly away from 135°->180° to reveal the live outer display seamlessly.
            Row()
              .width('100%')
              .height('100%')
              .borderRadius({
                topLeft: this.computeLayout().outerR,
                bottomLeft: this.computeLayout().outerR,
                topRight: 0,
                bottomRight: 0,
              })
              .linearGradient({
                angle: 105,
                colors: [
                  ['#2B303C', 0.0],
                  ['#1B1E27', 0.50],
                  ['#12151C', 0.85],
                  ['#262B36', 1.0],
                ],
              })
              .opacity(Math.max(0, Math.min(0.62, ((180 - this.computeLayout().foldDeg) / 55) * 0.62)))
          }
        }
        .width(this.computeLayout().baseW)
        .height(this.computeLayout().baseH)
        .borderRadius({
          topLeft: this.computeLayout().outerR,
          bottomLeft: this.computeLayout().outerR,
          topRight: 0,
          bottomRight: 0,
        })
        .border(this.showBezel
          ? {
              width: {
                top: this.computeLayout().bezelW,
                left: this.computeLayout().bezelW,
                bottom: this.computeLayout().bezelW,
                right: 0,
              },
              color: '#8A92A4',
            }
          : { width: 0, color: '#00000000' })
        .opacity(this.computeLayout().foldDeg >= 168
          ? Math.max(0, (180 - this.computeLayout().foldDeg) / 12)
          : 1)
        .position({
          x: this.computeLayout().spineX - this.computeLayout().baseW,
          y: this.computeLayout().baseY,
        })
        .rotate({
          x: 0,
          y: 1,
          z: 0,
          centerX: '100%',
          centerY: '50%',
          angle: this.computeLayout().foldDeg,
          perspective: 820,
        })
        .hitTestBehavior(HitTestMode.None)
      }

      // 5. Crisp vertical hinge crease seam centered right on spineX
      if (this.creaseOpacity() > 0.01) {
        Row()
          .width(20)
          .height(this.computeLayout().baseH)
          .linearGradient({
            angle: 90,
            colors: [
              ['#00000000', 0.0],
              ['#60000000', 0.42],
              ['#38FFFFFF', 0.50],
              ['#70000000', 0.58],
              ['#00000000', 1.0],
            ],
          })
          .opacity(this.creaseOpacity())
          .position({ x: this.computeLayout().spineX - 10, y: this.computeLayout().baseY })
          .hitTestBehavior(HitTestMode.None)
      }

      // 6. Hardware chrome aligned directly to spineX / baseY / baseW / baseH
      if (this.showBezel) {
        // Right-edge Power / Touch ID side button
        Row()
          .width(3)
          .height(this.posture === DUO_POSTURE_FOLDED ? 48 : 38)
          .borderRadius({ topRight: 2.5, bottomRight: 2.5 })
          .linearGradient({
            angle: 180,
            colors: [['#B5BCCB', 0.0], ['#636977', 0.5], ['#2F333E', 1.0]],
          })
          .border({ width: { top: 0.4, bottom: 0.4, right: 0.4 }, color: '#55FFFFFF' })
          .position({
            x: this.computeLayout().spineX + this.computeLayout().baseW - 0.5,
            y: this.computeLayout().baseY + this.computeLayout().baseH * 0.16,
          })
          .hitTestBehavior(HitTestMode.None)

        if (this.posture === DUO_POSTURE_FOLDED) {
          // Cylindrical titanium hinge spine along the closed left edge
          Row()
            .width(7)
            .height(Math.max(40, this.computeLayout().baseH - 16))
            .borderRadius({ topLeft: 5, bottomLeft: 5 })
            .linearGradient({
              angle: 90,
              colors: [
                ['#1B1E25', 0.0],
                ['#585E6C', 0.18],
                ['#A8B0BF', 0.40],
                ['#717787', 0.65],
                ['#2B2F39', 0.88],
                ['#12141A', 1.0],
              ],
            })
            .border({ width: { top: 0.6, bottom: 0.6, left: 0.6 }, color: '#68FFFFFF' })
            .position({
              x: this.computeLayout().spineX - 6.5,
              y: this.computeLayout().baseY + 8,
            })
            .hitTestBehavior(HitTestMode.None)

          // Top-edge Volume buttons
          Row({ space: 10 }) {
            Row()
              .width(24)
              .height(3)
              .borderRadius({ topLeft: 2, topRight: 2 })
              .linearGradient({
                angle: 90,
                colors: [['#3B404C', 0.0], ['#A4AAB8', 0.5], ['#3B404C', 1.0]],
              })
            Row()
              .width(24)
              .height(3)
              .borderRadius({ topLeft: 2, topRight: 2 })
              .linearGradient({
                angle: 90,
                colors: [['#3B404C', 0.0], ['#A4AAB8', 0.5], ['#3B404C', 1.0]],
              })
          }
          .position({
            x: this.computeLayout().spineX + this.computeLayout().baseW * 0.36,
            y: this.computeLayout().baseY - 2.5,
          })
          .hitTestBehavior(HitTestMode.None)
        } else if (this.computeLayout().leftProjW >= 12) {
          // Center hinge axis notches on top & bottom frame edges (only when left leaf is visible so they never protrude at 90°)
          Row()
            .width(Math.min(22, this.computeLayout().leftProjW * 2))
            .height(2.5)
            .borderRadius(1.5)
            .backgroundColor('#8A92A4')
            .opacity(0.65)
            .position({
              x: this.computeLayout().spineX - Math.min(11, this.computeLayout().leftProjW),
              y: this.computeLayout().baseY - 1.5,
            })
            .hitTestBehavior(HitTestMode.None)
          Row()
            .width(Math.min(22, this.computeLayout().leftProjW * 2))
            .height(2.5)
            .borderRadius(1.5)
            .backgroundColor('#8A92A4')
            .opacity(0.65)
            .position({
              x: this.computeLayout().spineX - Math.min(11, this.computeLayout().leftProjW),
              y: this.computeLayout().baseY + this.computeLayout().baseH - 1,
            })
            .hitTestBehavior(HitTestMode.None)
        }
      }
    }
    .width(this.computeLayout().stageW)
    .height(this.computeLayout().stageH)
  }

  build() {
    Stack({ alignContent: Alignment.Center }) {
      // Soft radial studio backdrop matching Xcode Device Hub canvas
      Column()
        .width('100%')
        .height('100%')
        .linearGradient({
          angle: 180,
          colors: [
            ['#14161D', 0.0],
            ['#0C0E13', 0.55],
            ['#08090D', 1.0],
          ],
        })

      Column() {
        Blank()

        this.duoStage()

        Blank()

        // Xcode Device Hub–style minimal translucent posture toolbar beneath the bezel
        Column({ space: 8 }) {
          if (this.controlsExpanded) {
            Row({ space: 10 }) {
              Text('0°')
                .fontSize(10.5)
                .fontColor('#8A909E')
              Slider({
                value: this.hingeAngle,
                min: 0,
                max: 180,
                step: 1,
                style: SliderStyle.OutSet,
              })
                .layoutWeight(1)
                .trackColor('#333846')
                .selectedColor('#F2F4F8')
                .blockColor('#FFFFFF')
                .onChange((value: number, _mode: SliderChangeMode) => {
                  this.onSliderHingeChange(value);
                })
              Text(`${Math.round(this.hingeAngle)}°`)
                .fontSize(10.5)
                .fontWeight(FontWeight.Medium)
                .fontColor('#E5E7EE')
                .width(30)
                .textAlign(TextAlign.End)
            }
            .width('100%')
            .padding({ left: 6, right: 6 })
            .alignItems(VerticalAlign.Center)
          }

          Row({ space: 2 }) {
            this.quickPostureButton('闭合', 0, DUO_POSTURE_FOLDED)
            this.quickPostureButton('半折', 90, DUO_POSTURE_HALF_FOLDED)
            this.quickPostureButton('书本', 110, DUO_POSTURE_HALF_FOLDED)
            this.quickPostureButton('展开', 180, DUO_POSTURE_EXPANDED)

            Divider()
              .vertical(true)
              .height(16)
              .color('#2EFFFFFF')
              .margin({ left: 4, right: 4 })

            Button(this.showBezel ? '无框' : '边框')
              .height(28)
              .fontSize(11)
              .fontColor(this.showBezel ? '#C6CBD6' : '#0B0C0F')
              .backgroundColor(this.showBezel ? '#00000000' : '#E6EAF2')
              .borderRadius(999)
              .padding({ left: 9, right: 9 })
              .onClick(() => {
                animateTo({ duration: 220, curve: Curve.EaseOut }, () => {
                  this.showBezel = !this.showBezel;
                });
                this.onHaptic(false);
              })

            Button(this.controlsExpanded ? '收起' : `${Math.round(this.hingeAngle)}°`)
              .height(28)
              .fontSize(11)
              .fontColor('#D4D8E4')
              .backgroundColor(this.controlsExpanded ? '#2C3240' : '#00000000')
              .borderRadius(999)
              .padding({ left: 9, right: 9 })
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
        .width(this.controlsExpanded ? Math.min(360, this.containerWidthVp - 24) : undefined)
        .borderRadius(999)
        .backgroundColor('#CC181B24')
        .border({ width: 0.75, color: '#2EFFFFFF' })
        .shadow({ radius: 22, color: '#80000000', offsetX: 0, offsetY: 8 })
        .margin({ bottom: 26 })
      }
      .width('100%')
      .height('100%')
      .alignItems(HorizontalAlign.Center)
    }
    .width('100%')
    .height('100%')
    .backgroundColor('#08090D')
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
