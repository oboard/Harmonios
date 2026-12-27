import { PanelFrame, panelFrame, remoteKey, TV_BACK, TV_HOME, TV_PLAY, TvClickpad, zoomPanel } from '../model/TvControls';
import { tvOutput } from '../model/TvOutput';

@Component
export struct TvPanel {
  @BuilderParam surface: () => void = this.emptySurface;

  @Builder
  private emptySurface() {}

  @Prop homeView: boolean = false;
  @Prop external: boolean = false;
  @Prop outputAvailable: boolean = false;
  @Prop outputError: string = '';
  press: (code: number) => void = () => {};
  touch: (phase: number, x: number, y: number) => void = () => {};
  @State private w: number = 360;
  @State private h: number = 640;
  @State private frame: PanelFrame = panelFrame(360, 640, 16 / 9, 1, 0, 0);
  @State private locked: boolean = false;
  @State private dim: boolean = false;
  private timer: number = -1;
  private pad: TvClickpad = new TvClickpad();
  private distance: number = 0;
  private centerX: number = 0;
  private centerY: number = 0;
  private pinching: boolean = false;
  private touching: boolean = false;
  private lastX: number = 0;
  private lastY: number = 0;

  aboutToDisappear(): void {
    clearTimeout(this.timer);
  }

  private wake(): void {
    this.dim = false;
    clearTimeout(this.timer);
    if (this.external) {
      this.timer = setTimeout(() => { this.dim = true; }, 15000);
    }
  }

  private reset(): void {
    this.frame = panelFrame(this.w, this.h, this.homeView ? 1 : 16 / 9, 1, 0, 0);
    this.distance = 0;
    this.pinching = false;
    this.cancelFinger();
    this.pad.cancel();
    this.wake();
  }

  private cancelFinger(): void {
    if (this.touching) this.touch(3, this.lastX, this.lastY);
    this.touching = false;
  }

  private handlePanelTouch(event: TouchEvent): void {
    this.wake();
    const points = event.touches;
    if (event.type === TouchType.Cancel) {
      this.pad.cancel();
      this.cancelFinger();
      this.pinching = false;
      this.distance = 0;
      return;
    }
    if (points.length >= 2 && event.type !== TouchType.Up) {
      this.pad.cancel();
      this.cancelFinger();
      this.pinching = true;
      if (this.external) return;
      const a = points[0];
      const b = points[1];
      const x = (a.x + b.x - this.w) / 2;
      const y = (a.y + b.y - this.h) / 2;
      const d = Math.max(1, Math.hypot(a.x - b.x, a.y - b.y));
      if (this.distance > 0) {
        this.frame = zoomPanel(this.frame, this.w, this.h, d / this.distance, this.centerX, this.centerY, x, y);
      }
      this.distance = d;
      this.centerX = x;
      this.centerY = y;
      return;
    }
    if (this.pinching) {
      this.distance = 0;
      if (event.type === TouchType.Up && points.length === 0) this.pinching = false;
      if (event.type !== TouchType.Down) return;
      this.pinching = false;
    }
    const point = event.changedTouches[0] ?? points[0];
    if (!point) return;
    if (!this.homeView) {
      if (event.type === TouchType.Down) this.pad.begin(point.x, point.y, Date.now());
      if (event.type === TouchType.Up) this.press(this.pad.release(point.x, point.y, Date.now()));
      return;
    }
    const f = this.frame;
    const x = (point.x - this.w / 2 - f.x) / (f.width * f.zoom) + 0.5;
    const y = (point.y - this.h / 2 - f.y) / (f.height * f.zoom) + 0.5;
    if (event.type === TouchType.Down) this.touching = x >= 0 && x <= 1 && y >= 0 && y <= 1;
    if (!this.touching) return;
    this.lastX = Math.min(1, Math.max(0, x));
    this.lastY = Math.min(1, Math.max(0, y));
    this.touch(event.type === TouchType.Down ? 0 : (event.type === TouchType.Up ? 2 : 1), this.lastX, this.lastY);
    if (event.type === TouchType.Up) this.touching = false;
  }

  @Builder
  private remoteButton(label: string, code: number) {
    Button(label)
      .fontSize(14)
      .backgroundColor('#B3333333')
      .onClick(() => { this.wake(); this.press(code); })
  }

  build() {
    Stack() {
      Stack() {
        this.surface()
      }
      .width(this.frame.width)
      .height(this.frame.height)
      .scale({ x: this.frame.zoom, y: this.frame.zoom })
      .translate({ x: this.frame.x, y: this.frame.y })
      .opacity(this.external ? 0 : 1)
      .hitTestBehavior(this.homeView && this.locked ? HitTestMode.Default : HitTestMode.None)

      if (this.external) {
        Column({ space: 16 }) {
          Text('Apple TV').fontSize(24).fontWeight(FontWeight.Bold).fontColor(Color.White)
          Text('滑动移动焦点，轻点选择，长按回到主屏幕').fontSize(14).fontColor('#CCCCCC')
        }
        .justifyContent(FlexAlign.Center)
        .width('100%')
        .height('100%')
        .backgroundColor('#101013')
        .onAppear(() => this.reset())
        .onDisAppear(() => this.reset())
      }

      if (!this.homeView || !this.locked) {
        Column()
          .width('100%')
          .height('100%')
          .hitTestBehavior(HitTestMode.Block)
          .onTouch((event: TouchEvent) => this.handlePanelTouch(event))
      }

      Column({ space: 8 }) {
        if (this.outputError.length > 0) {
          Text(this.outputError).fontSize(13).fontColor(Color.White).backgroundColor('#99333333')
        }
        Row({ space: 8 }) {
          if (this.homeView) {
            Button(this.locked ? '调整画面' : '锁定缩放')
              .fontSize(13)
              .backgroundColor('#99333333')
              .onClick(() => { this.cancelFinger(); this.locked = !this.locked; })
          } else {
            this.remoteButton('返回', TV_BACK)
            this.remoteButton('主屏幕', TV_HOME)
            this.remoteButton('播放/暂停', TV_PLAY)
            if (this.outputAvailable) {
              Button(this.external ? '本机' : '外屏')
                .fontSize(14)
                .onClick(() => tvOutput.toggle())
            }
          }
        }
      }
      .opacity(this.external && this.dim ? 0 : 1)
      .hitTestBehavior(this.external && this.dim ? HitTestMode.None : HitTestMode.Default)
      .position({ x: '50%', y: '100%' })
      .markAnchor({ x: '50%', y: '100%' })
      .translate({ y: -16 })

      if (this.external && this.dim) {
        Column().width('100%').height('100%').backgroundColor(Color.Black).hitTestBehavior(HitTestMode.None)
      }
    }
    .width('100%')
    .height('100%')
    .clip(true)
    .backgroundColor(Color.Black)
    .focusable(true)
    .defaultFocus(true)
    .onKeyEvent((event: KeyEvent): boolean => {
      if (this.homeView) return false;
      const code = remoteKey(event.keyCode);
      if (!code) return false;
      this.wake();
      if (event.type === KeyType.Down) this.press(code);
      return true;
    })
    .onAreaChange((_old: Area, area: Area) => {
      this.w = Math.max(1, Number(area.width));
      this.h = Math.max(1, Number(area.height));
      this.reset();
    })
  }
}
