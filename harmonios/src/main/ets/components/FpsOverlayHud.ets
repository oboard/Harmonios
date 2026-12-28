import { batteryInfo } from '@kit.BasicServicesKit';

interface NativePerfSnapshot {
  fps?: number;
  targetHz?: number;
  p50Ms?: number;
  p95Ms?: number;
  presentP50Ms?: number;
  presentP95Ms?: number;
  drawsPerSec?: number;
  passesPerSec?: number;
  presentedFrames?: number;
  cpuPct?: number;
  cpuFreq?: string;
  gpuPct?: number;
  gpuMemMb?: number;
  appMemMb?: number;
  rssMb?: number;
  rssAnonMb?: number;
  memPct?: number;
  memUsedMb?: number;
  memTotalMb?: number;
  liveProcs?: number;
  threads?: number;
  temps?: number[];
  history?: number[];
}

interface FallbackStatusSnapshot {
  presentedFrames?: number;
  liveProcessCount?: number;
}

const HUD_WIDTH = 176;
const HUD_EST_HEIGHT = 72;
const HIST_LEN = 24;

@Component
export struct FpsOverlayHud {
  @Prop hostViewportW: number = 400;
  @Prop hostViewportH: number = 840;

  onSamplePerf: () => string = () => '';
  onSampleStatus: () => string = () => '';

  @State private fps: number = 0;
  @State private targetHz: number = 120;
  @State private p95Text: string = '0.0MS';
  @State private p95Ms: number = 0;
  @State private rendererLine: string = 'VK · IDLE';
  @State private tempText: string = '--C';
  @State private cpuPct: number = 0;
  @State private cpuSub: string = '--';
  @State private gpuPct: number = 0;
  @State private gpuSub: string = '--';
  @State private memPct: number = 0;
  @State private appMemPct: number = 0;
  @State private appMemSub: string = '--';
  @State private memSub: string = '--';
  @State private history: number[] = new Array<number>(HIST_LEN).fill(0);

  @State private posX: number = -1;
  @State private posY: number = 54;
  @State private dragging: boolean = false;

  private dragStartX: number = 0;
  private dragStartY: number = 0;
  private dragOrigX: number = 0;
  private dragOrigY: number = 0;
  private pollTimer: number = -1;
  private fallbackPrevFrames: number = -1;
  private fallbackPrevMs: number = 0;

  aboutToAppear(): void {
    this.sampleOnce();
    this.pollTimer = setInterval(() => {
      this.sampleOnce();
    }, 500);
  }

  aboutToDisappear(): void {
    if (this.pollTimer !== -1) {
      clearInterval(this.pollTimer);
      this.pollTimer = -1;
    }
  }

  private resolvedX(): number {
    const margin = 10;
    const maxX = Math.max(margin, this.hostViewportW - HUD_WIDTH - margin);
    if (this.posX < 0) {
      return maxX;
    }
    return Math.max(margin, Math.min(maxX, this.posX));
  }

  private resolvedY(): number {
    const minY = 36;
    const maxY = Math.max(minY, this.hostViewportH - HUD_EST_HEIGHT - 24);
    return Math.max(minY, Math.min(maxY, this.posY));
  }

  private formatMb(mb: number): string {
    if (mb >= 1024) {
      return `${(mb / 1024).toFixed(1)}G`;
    }
    return `${Math.round(mb)}M`;
  }

  private readBatteryTempC(): number {
    try {
      const raw = Number(batteryInfo.batteryTemperature);
      if (Number.isFinite(raw) && raw > 0) {
        return raw / 10.0;
      }
    } catch (_) {
    }
    return 0;
  }

  private sampleOnce(): void {
    const rawPerf = this.onSamplePerf();
    if (rawPerf && rawPerf.length > 2) {
      try {
        const snap = JSON.parse(rawPerf) as NativePerfSnapshot;
        const hz = Math.max(30, Math.round(snap.targetHz ?? 120));
        const curFps = Math.max(0, Math.round(snap.fps ?? 0));
        const p95 = Number(snap.p95Ms ?? 0);
        const p50 = Number(snap.p50Ms ?? 0);
        const draws = Math.max(0, Math.round(snap.drawsPerSec ?? 0));

        this.fps = curFps;
        this.targetHz = hz;
        this.p95Ms = p95;
        this.p95Text = `${p95.toFixed(1)}MS`;
        this.rendererLine = curFps > 0
          ? `VK P50 ${p50.toFixed(1)} · ${draws}D`
          : `VK · P${snap.liveProcs ?? 0} · T${snap.threads ?? 0}`;

        this.cpuPct = Math.max(0, Math.min(100, Math.round(snap.cpuPct ?? 0)));
        if (snap.cpuFreq && snap.cpuFreq.length > 0) {
          this.cpuSub = snap.cpuFreq;
        } else {
          this.cpuSub = `${snap.liveProcs ?? 0}P/${snap.threads ?? 0}T`;
        }

        this.gpuPct = Math.max(0, Math.min(100, Math.round(snap.gpuPct ?? 0)));
        const gpuMemMb = (snap.gpuMemMb && snap.gpuMemMb > 0)
          ? snap.gpuMemMb
          : ((snap.rssAnonMb && snap.rssAnonMb > 0) ? snap.rssAnonMb : (snap.rssMb ?? 0));
        this.gpuSub = gpuMemMb > 0
          ? this.formatMb(gpuMemMb)
          : `${(snap.presentP50Ms ?? 0).toFixed(1)}ms`;

        const totalMb = Math.max(0, snap.memTotalMb ?? 0);
        const usedMb = Math.max(0, snap.memUsedMb ?? (snap.rssMb ?? 0));
        const appMb = Math.max(0, (snap.appMemMb && snap.appMemMb > 0) ? snap.appMemMb : (snap.rssMb ?? 0));
        const clampedAppMb = usedMb > 0 ? Math.min(appMb, usedMb) : appMb;
        this.memPct = Math.max(0, Math.min(100, Math.round(snap.memPct ?? 0)));
        this.appMemPct = totalMb > 0
          ? Math.max(0, Math.min(this.memPct, Math.round((clampedAppMb / totalMb) * 100)))
          : 0;
        this.appMemSub = this.formatMb(appMb);
        this.memSub = this.formatMb(usedMb);

        const temps = snap.temps ?? [];
        if (temps.length >= 2) {
          this.tempText = `${temps.join('/')}C`;
        } else if (temps.length === 1) {
          this.tempText = `${temps[0]}C`;
        } else {
          const batC = this.readBatteryTempC();
          this.tempText = batC > 0 ? `${batC.toFixed(1)}C` : '--C';
        }

        if (snap.history && snap.history.length > 0) {
          const nextHist: number[] = [];
          const src = snap.history;
          for (let i = 0; i < HIST_LEN; i++) {
            const idx = src.length - HIST_LEN + i;
            nextHist.push(idx >= 0 ? Math.max(0, src[idx]) : 0);
          }
          this.history = nextHist;
        }
        return;
      } catch (_) {
      }
    }

    // Fallback path when running against an older hmruntime without getIosSimulatorPerfSnapshot.
    const now = Date.now();
    const rawStatus = this.onSampleStatus();
    if (rawStatus && rawStatus.length > 2) {
      try {
        const st = JSON.parse(rawStatus) as FallbackStatusSnapshot;
        const frames = Number(st.presentedFrames ?? 0);
        if (this.fallbackPrevFrames >= 0 && now > this.fallbackPrevMs) {
          const dtSec = (now - this.fallbackPrevMs) / 1000.0;
          const curFps = Math.max(0, Math.round((frames - this.fallbackPrevFrames) / dtSec));
          this.fps = curFps;
          const ft = curFps > 0 ? (1000.0 / curFps) : 0;
          this.p95Ms = ft;
          this.p95Text = `${ft.toFixed(1)}MS`;
          this.rendererLine = `VK · P${st.liveProcessCount ?? 0}`;
          const nextHist = this.history.slice(1);
          nextHist.push(curFps);
          this.history = nextHist;
        }
        this.fallbackPrevFrames = frames;
        this.fallbackPrevMs = now;
      } catch (_) {
      }
    }

    const batC = this.readBatteryTempC();
    this.tempText = batC > 0 ? `${batC.toFixed(1)}C` : '--C';
  }

  private p95Color(): string {
    if (this.p95Ms <= 0) {
      return '#8B94A3';
    }
    const budget = 1000.0 / Math.max(30, this.targetHz);
    if (this.p95Ms > budget * 1.65) {
      return '#F08378';
    }
    if (this.p95Ms > budget * 1.15) {
      return '#F2C166';
    }
    return '#3AD6B3';
  }

  private barHeightPct(sampleFps: number): number {
    if (sampleFps <= 0) {
      return 6;
    }
    const ratio = sampleFps / Math.max(30, this.targetHz);
    return Math.max(10, Math.min(100, Math.round(ratio * 100)));
  }

  private barColor(sampleFps: number): string {
    if (sampleFps <= 0) {
      return '#2A3342';
    }
    const ratio = sampleFps / Math.max(30, this.targetHz);
    if (ratio >= 0.78) {
      return '#18CEAC';
    }
    if (ratio >= 0.45) {
      return '#E3A752';
    }
    return '#DF645B';
  }

  private metricBarColor(pct: number): string {
    if (pct >= 85) {
      return '#E2685F';
    }
    if (pct >= 68) {
      return '#E6AE55';
    }
    return '#19CFA9';
  }

  private totalMemBarColor(pct: number): string {
    if (pct >= 85) {
      return '#E2685F';
    }
    if (pct >= 68) {
      return '#E6AE55';
    }
    return '#5B8DEF';
  }

  private handleDrag(event: TouchEvent): void {
    if (!event.touches || event.touches.length === 0) {
      return;
    }
    const tx = event.touches[0].windowX;
    const ty = event.touches[0].windowY;
    if (event.type === TouchType.Down) {
      this.dragging = true;
      this.dragStartX = tx;
      this.dragStartY = ty;
      this.dragOrigX = this.resolvedX();
      this.dragOrigY = this.resolvedY();
    } else if (event.type === TouchType.Move && this.dragging) {
      const dx = tx - this.dragStartX;
      const dy = ty - this.dragStartY;
      const maxX = Math.max(10, this.hostViewportW - HUD_WIDTH - 10);
      const maxY = Math.max(36, this.hostViewportH - HUD_EST_HEIGHT - 24);
      this.posX = Math.max(10, Math.min(maxX, this.dragOrigX + dx));
      this.posY = Math.max(36, Math.min(maxY, this.dragOrigY + dy));
    } else if (event.type === TouchType.Up || event.type === TouchType.Cancel) {
      this.dragging = false;
    }
  }

  build() {
    Column({ space: 3.5 }) {
      // Top section: FPS + P95 on left, rolling FPS bar graph + TEMP on right
      Row({ space: 5 }) {
        Column({ space: 0.5 }) {
          Row({ space: 3 }) {
            Text('FPS')
              .fontSize(7.5)
              .lineHeight(9)
              .fontWeight(FontWeight.Bold)
              .fontFamily('monospace')
              .fontColor('#8B94A3')
            Text(`P95 ${this.p95Text}`)
              .fontSize(7.5)
              .lineHeight(9)
              .fontWeight(FontWeight.Bold)
              .fontFamily('monospace')
              .fontColor(this.p95Color())
              .maxLines(1)
          }

          Row({ space: 1 }) {
            Text(`${this.fps}`)
              .fontSize(20)
              .lineHeight(21)
              .fontWeight(FontWeight.Bold)
              .fontFamily('monospace')
              .fontColor('#F2F5FA')
            Text(`/${this.targetHz}`)
              .fontSize(10)
              .lineHeight(12)
              .fontWeight(FontWeight.Medium)
              .fontFamily('monospace')
              .fontColor('#8B94A3')
              .margin({ bottom: 1.5 })
          }
          .alignItems(VerticalAlign.Bottom)

          Text(this.rendererLine)
            .fontSize(6.8)
            .lineHeight(8)
            .fontWeight(FontWeight.Medium)
            .fontFamily('monospace')
            .fontColor('#98A2B3')
            .maxLines(1)
            .textOverflow({ overflow: TextOverflow.Clip })
        }
        .width(78)
        .alignItems(HorizontalAlign.Start)

        Column({ space: 2 }) {
          Row({ space: 1 }) {
            ForEach(this.history, (sample: number, idx: number) => {
              Column()
                .layoutWeight(1)
                .height(`${this.barHeightPct(sample)}%`)
                .backgroundColor(this.barColor(sample))
                .borderRadius({ topLeft: 0.8, topRight: 0.8 })
            }, (sample: number, idx: number) => `${idx}_${sample}`)
          }
          .width('100%')
          .height(24)
          .padding({ left: 2, right: 2, top: 2, bottom: 1.5 })
          .backgroundColor('#4D0A0D12')
          .borderRadius(3)
          .alignItems(VerticalAlign.Bottom)

          Row({ space: 2 }) {
            Text('TEMP')
              .fontSize(7)
              .lineHeight(8.5)
              .fontWeight(FontWeight.Bold)
              .fontFamily('monospace')
              .fontColor('#8B94A3')
            Text(this.tempText)
              .fontSize(7)
              .lineHeight(8.5)
              .fontWeight(FontWeight.Medium)
              .fontFamily('monospace')
              .fontColor('#C9D2DF')
              .maxLines(1)
          }
          .width('100%')
          .justifyContent(FlexAlign.SpaceBetween)
        }
        .layoutWeight(1)
      }
      .width('100%')
      .alignItems(VerticalAlign.Top)

      // Bottom section: CPU / GPU / MEM 3-column strip (inlined for ArkUI @State reactivity)
      Row({ space: 5 }) {
        Column({ space: 2 }) {
          Text(`CPU ${this.cpuPct}%`)
            .fontSize(7.5)
            .lineHeight(9)
            .fontWeight(FontWeight.Bold)
            .fontFamily('monospace')
            .fontColor('#DCE2EC')
            .maxLines(1)
          Stack({ alignContent: Alignment.Start }) {
            Row()
              .width(`${Math.max(5, Math.min(100, this.cpuPct))}%`)
              .height('100%')
              .backgroundColor(this.metricBarColor(this.cpuPct))
              .borderRadius(1.5)
          }
          .width('100%')
          .height(2.5)
          .backgroundColor('#24FFFFFF')
          .borderRadius(1.5)
          .clip(true)
          Text(this.cpuSub)
            .fontSize(7)
            .lineHeight(8.5)
            .fontWeight(FontWeight.Medium)
            .fontFamily('monospace')
            .fontColor('#9AA4B4')
            .maxLines(1)
        }
        .layoutWeight(1)
        .alignItems(HorizontalAlign.Start)

        Column({ space: 2 }) {
          Text(`GPU ${this.gpuPct}%`)
            .fontSize(7.5)
            .lineHeight(9)
            .fontWeight(FontWeight.Bold)
            .fontFamily('monospace')
            .fontColor('#DCE2EC')
            .maxLines(1)
          Stack({ alignContent: Alignment.Start }) {
            Row()
              .width(`${Math.max(5, Math.min(100, this.gpuPct))}%`)
              .height('100%')
              .backgroundColor(this.metricBarColor(this.gpuPct))
              .borderRadius(1.5)
          }
          .width('100%')
          .height(2.5)
          .backgroundColor('#24FFFFFF')
          .borderRadius(1.5)
          .clip(true)
          Text(this.gpuSub)
            .fontSize(7)
            .lineHeight(8.5)
            .fontWeight(FontWeight.Medium)
            .fontFamily('monospace')
            .fontColor('#9AA4B4')
            .maxLines(1)
        }
        .layoutWeight(1)
        .alignItems(HorizontalAlign.Start)

        Column({ space: 2 }) {
          Text(`MEM ${this.memPct}%`)
            .fontSize(7.5)
            .lineHeight(9)
            .fontWeight(FontWeight.Bold)
            .fontFamily('monospace')
            .fontColor('#DCE2EC')
            .maxLines(1)
          Stack({ alignContent: Alignment.Start }) {
            // Segment 2 (back): total phone memory used
            Row()
              .width(`${Math.max(5, Math.min(100, this.memPct))}%`)
              .height('100%')
              .backgroundColor(this.totalMemBarColor(this.memPct))
              .borderRadius(1.5)
            // Segment 1 (front): Harmonios app memory footprint
            if (this.appMemPct > 0) {
              Row()
                .width(`${Math.max(4, Math.min(this.memPct, this.appMemPct))}%`)
                .height('100%')
                .backgroundColor('#22D3EE')
                .borderRadius(1.5)
            }
          }
          .width('100%')
          .height(2.5)
          .backgroundColor('#24FFFFFF')
          .borderRadius(1.5)
          .clip(true)
          Text() {
            Span(this.appMemSub)
              .fontColor('#22D3EE')
            Span(`/${this.memSub}`)
              .fontColor('#9AA4B4')
          }
          .fontSize(7)
          .lineHeight(8.5)
          .fontWeight(FontWeight.Medium)
          .fontFamily('monospace')
          .maxLines(1)
        }
        .layoutWeight(1)
        .alignItems(HorizontalAlign.Start)
      }
      .width('100%')
    }
    .width(HUD_WIDTH)
    .padding({ left: 6, right: 6, top: 4.5, bottom: 4.5 })
    .borderRadius(7.5)
    .backgroundColor(this.dragging ? '#E61A1E28' : '#D4171B23')
    .backgroundBlurStyle(BlurStyle.Thin, {
      colorMode: ThemeColorMode.DARK,
      adaptiveColor: AdaptiveColor.DEFAULT,
      scale: 0.85,
    })
    .border({ width: 0.6, color: this.dragging ? '#48FFFFFF' : '#2CFFFFFF' })
    .shadow({
      radius: 10,
      color: '#66000000',
      offsetX: 0,
      offsetY: 3,
    })
    .position({
      x: this.resolvedX(),
      y: this.resolvedY(),
    })
    .zIndex(920)
    .onTouch((event: TouchEvent) => {
      this.handleDrag(event);
    })
  }
}
