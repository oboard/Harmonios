export const WATCH_BAND_COLORS: string[] = [
  '#20242E', // Midnight
  '#19191B', // Black
  '#21355A', // Navy
  '#2E3B30', // Forest
  '#4A2632', // Plum
  '#E4DDCD', // Starlight
  '#E2632B', // Orange
];

export type WatchBandPlacement = 'top' | 'bottom';

export interface WatchBandMetrics {
  width: number;
  height: number;
  outerRadius: number;
  lugRadius: number;
  overlapMargin: number;
  shadeHeight: number;
}

export function resolveWatchBandColor(colorIdx: number): string {
  if (WATCH_BAND_COLORS.length === 0) {
    return '#20242E';
  }
  const normalized = ((Math.floor(colorIdx) % WATCH_BAND_COLORS.length) + WATCH_BAND_COLORS.length)
    % WATCH_BAND_COLORS.length;
  return WATCH_BAND_COLORS[normalized];
}

export function getWatchBandMetrics(placement: WatchBandPlacement): WatchBandMetrics {
  return {
    width: 196,
    height: 118,
    outerRadius: 32,
    lugRadius: 6,
    overlapMargin: -16,
    shadeHeight: placement === 'top' ? 48 : 44,
  };
}

@Component
export struct WatchBandView {
  @Prop placement: WatchBandPlacement = 'top';
  @Prop colorIdx: number = 0;

  private readonly holeIndices: number[] = [0, 1, 2, 3, 4];

  build() {
    Stack({ alignContent: Alignment.Center }) {
      Column()
        .width(getWatchBandMetrics(this.placement).width)
        .height(getWatchBandMetrics(this.placement).height)
        .borderRadius(this.placement === 'top'
          ? {
              topLeft: getWatchBandMetrics('top').outerRadius,
              topRight: getWatchBandMetrics('top').outerRadius,
              bottomLeft: getWatchBandMetrics('top').lugRadius,
              bottomRight: getWatchBandMetrics('top').lugRadius,
            }
          : {
              topLeft: getWatchBandMetrics('bottom').lugRadius,
              topRight: getWatchBandMetrics('bottom').lugRadius,
              bottomLeft: getWatchBandMetrics('bottom').outerRadius,
              bottomRight: getWatchBandMetrics('bottom').outerRadius,
            })
        .backgroundColor(resolveWatchBandColor(this.colorIdx))
        .linearGradient({
          angle: 90,
          colors: [
            ['#40000000', 0.0],
            ['#18FFFFFF', 0.28],
            ['#00000000', 0.55],
            ['#4D000000', 1.0],
          ],
        })
        .border({ width: 1, color: '#2AFFFFFF' })

      if (this.placement === 'top') {
        // Top shade curve where band bends behind the wrist
        Column()
          .width(getWatchBandMetrics('top').width)
          .height(getWatchBandMetrics('top').shadeHeight)
          .position({ x: 0, y: 0 })
          .borderRadius({
            topLeft: getWatchBandMetrics('top').outerRadius,
            topRight: getWatchBandMetrics('top').outerRadius,
          })
          .linearGradient({
            angle: 180,
            colors: [
              ['#88000000', 0.0],
              ['#00000000', 1.0],
            ],
          })
      } else {
        // Pin-and-tuck adjustment holes
        Column({ space: 9 }) {
          ForEach(this.holeIndices, (holeIdx: number) => {
            Row()
              .width(9)
              .height(6)
              .borderRadius(3)
              .backgroundColor('#80000000')
              .border({ width: 0.5, color: '#24FFFFFF' })
          }, (holeIdx: number) => `hole_${holeIdx}`)
        }
        .margin({ top: 14 })

        // Bottom shade curve
        Column()
          .width(getWatchBandMetrics('bottom').width)
          .height(getWatchBandMetrics('bottom').shadeHeight)
          .position({
            x: 0,
            y: getWatchBandMetrics('bottom').height - getWatchBandMetrics('bottom').shadeHeight,
          })
          .borderRadius({
            bottomLeft: getWatchBandMetrics('bottom').outerRadius,
            bottomRight: getWatchBandMetrics('bottom').outerRadius,
          })
          .linearGradient({
            angle: 0,
            colors: [
              ['#88000000', 0.0],
              ['#00000000', 1.0],
            ],
          })
      }
    }
    .width(getWatchBandMetrics(this.placement).width)
    .height(getWatchBandMetrics(this.placement).height)
    .margin(this.placement === 'top'
      ? { bottom: getWatchBandMetrics('top').overlapMargin }
      : { top: getWatchBandMetrics('bottom').overlapMargin })
  }
}
