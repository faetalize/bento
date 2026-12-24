// The keyboard: how bright its backlight is, set through the data program, and the on-screen
// indicators of the backlight changed by a key and of Caps Lock and Num Lock.

import { command, data, lockKeys, onData } from "bento";
import { createEffect, createSignal } from "solid-js";
import {
  INDICATOR_SLIDER, Indicator, IndicatorLevel, IndicatorSwitch, Slider, indicate,
} from "bento:modules/ui";

/** The keyboard's backlight, or nothing without one. */
export const keyboardBacklight = () => {
  const light = data("keyboard-backlight");
  return light?.available ? light : undefined;
};

/** How bright the keyboard's backlight is, as a slider that stops at each of its levels, its icon
 * turning it off and back on. */
export function KeyboardBacklightSlider(props: { width?: number; onChange?: () => void }) {
  const value = () => keyboardBacklight()?.value ?? 0;
  return (
    <Slider
      width={props.width}
      icon="keyboard-brightness-symbolic"
      value={value()}
      steps={keyboardBacklight()?.levels}
      onChange={(next) => {
        command("keyboard-backlight", { value: next });
        props.onChange?.();
      }}
      onIcon={() => {
        command("keyboard-backlight", { on: value() === 0 });
        props.onChange?.();
      }}
    />
  );
}

/** How bright the keyboard's backlight is, for a moment after a key changes it. */
export function KeyboardBacklightIndicator() {
  onData("keyboard-backlight-stepped", () => indicate("keyboard-backlight"));
  return (
    <Indicator name="keyboard-backlight">
      <IndicatorLevel value={keyboardBacklight()?.value ?? 0}>
        <KeyboardBacklightSlider
          width={INDICATOR_SLIDER}
          onChange={() => indicate("keyboard-backlight")}
        />
      </IndicatorLevel>
    </Indicator>
  );
}

/** Whether Caps Lock or Num Lock is on, for a moment after it's pressed. */
export function LockKeysIndicator() {
  const [showing, setShowing] = createSignal<"caps" | "num">("caps");
  createEffect(lockKeys, (now, before) => {
    // How they are as bento says it first isn't a change.
    if (!now || !before) return;
    const changed = (["caps", "num"] as const).find((key) => now[key] !== before[key]);
    if (!changed) return;
    setShowing(changed);
    indicate("lock-keys");
  });
  return (
    <Indicator name="lock-keys">
      <IndicatorSwitch
        icon={
          showing() === "caps" ? "ph-arrow-fat-line-up-fill-symbolic" : "ph-numpad-bold-symbolic"
        }
        title={showing() === "caps" ? "Caps Lock" : "Num Lock"}
        on={Boolean(lockKeys()?.[showing()])}
      />
    </Indicator>
  );
}
