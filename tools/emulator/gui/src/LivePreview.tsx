import { Image, View, cleanup, signal } from "nsh";
import { EmulatorNative } from "harmonios-emulator-native";

/** Request the latest frame only when the previous image has decoded.
 * Keep the visible slot intact while loading into the other one. */
export function LivePreview(props: { baseUrl: string; onRate: (fps: number) => void }) {
  const slots = [signal(""), signal("")];
  const visible = signal(0);
  let pending = 0;
  let requestedAt = 0;
  let retryAfter = 0;
  let displayed = 0;
  let loaded = 0;
  let sampleStart = Date.now();

  function tick() {
    const now = Date.now();
    if (now - sampleStart >= 1000) {
      props.onRate(Math.round(loaded * 1000 / (now - sampleStart)));
      loaded = 0;
      sampleStart = now;
    }
    if ((pending && now - requestedAt < 1500) || now < retryAfter) return;
    const seq = EmulatorNative.previewSequence();
    if (!seq || seq === displayed) return;
    pending = seq;
    requestedAt = now;
    slots[1 - visible()].set(`${props.baseUrl}/frame.bmp?seq=${seq}&t=${now}`);
  }

  const timer = setInterval(tick, 16);
  cleanup(() => {
    clearInterval(timer);
    props.onRate(0);
  });

  return (
    <View style={{ flex: 1, pointerEvents: "none" }}>
      {slots.map((url, index) => (
        <Image
          src={url() || undefined}
          fadeDuration={0}
          onLoad={() => {
            if (!pending || index === visible()) return;
            displayed = pending;
            pending = 0;
            loaded++;
            visible.set(index);
          }}
          onError={() => {
            if (index === visible()) return;
            pending = 0;
            retryAfter = Date.now() + 500;
          }}
          style={{
            position: "absolute", top: 0, left: 0, width: "100%", height: "100%",
            opacity: visible() === index ? 1 : 0,
          }}
        />
      ))}
    </View>
  );
}
