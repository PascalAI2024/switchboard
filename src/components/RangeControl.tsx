import { useEffect, useRef, useState } from "react";
import { snapToStep } from "../lib/capabilities";

export interface RangeControlProps {
  label: string;
  min: number;
  max: number;
  step: number;
  unit?: string | null;
  value: number | null;
  disabled: boolean;
  onCommit: (nextValue: number) => void;
}

// The draft state starts from `value`; the parent remounts this control (key = revision)
// whenever a read or write settles, so the draft never has to be synced in an effect.
export function RangeControl({
  label,
  min,
  max,
  step,
  unit = null,
  value,
  disabled,
  onCommit,
}: RangeControlProps) {
  const [draftValue, setDraftValue] = useState<number | null>(value);
  const [inputText, setInputText] = useState<string>(value === null ? "" : String(value));
  const sliderRef = useRef<HTMLInputElement | null>(null);
  const commitRef = useRef<(nextValue: number) => void>(onCommit);

  useEffect(() => {
    commitRef.current = onCommit;
  }, [onCommit]);

  useEffect(() => {
    const slider = sliderRef.current;
    if (!slider) {
      return;
    }

    function handleNativeChange(event: Event) {
      const target = event.currentTarget as HTMLInputElement;
      const raw = target.valueAsNumber;
      const snapped = snapToStep(raw, min, max, step);
      setDraftValue(snapped);
      setInputText(String(snapped));
      commitRef.current(snapped);
    }

    slider.addEventListener("change", handleNativeChange);
    return () => {
      slider.removeEventListener("change", handleNativeChange);
    };
  }, [min, max, step]);

  function handleSliderInput(raw: number) {
    const snapped = snapToStep(raw, min, max, step);
    setDraftValue(snapped);
    setInputText(String(snapped));
  }

  function handleNumberKeyDown(key: string) {
    if (key === "Escape") {
      setDraftValue(value);
      setInputText(value === null ? "" : String(value));
      return;
    }

    if (key !== "Enter") {
      return;
    }

    const parsed = Number(inputText.trim());
    if (inputText.trim() === "" || !Number.isFinite(parsed)) {
      setDraftValue(value);
      setInputText(value === null ? "" : String(value));
      return;
    }

    const snapped = snapToStep(parsed, min, max, step);
    setDraftValue(snapped);
    setInputText(String(snapped));
    onCommit(snapped);
  }

  function handleNumberBlur() {
    setDraftValue(value);
    setInputText(value === null ? "" : String(value));
  }

  const sliderNumericValue = draftValue ?? min;
  const isUnknown = draftValue === null;

  return (
    <div className="range-control">
      <input
        ref={sliderRef}
        type="range"
        className={isUnknown ? "range-slider range-slider-unknown" : "range-slider"}
        aria-label={label}
        min={min}
        max={max}
        step={step}
        value={sliderNumericValue}
        disabled={disabled}
        onChange={(event) => handleSliderInput(event.currentTarget.valueAsNumber)}
      />
      <div className="range-number-wrap">
        <input
          type="number"
          className="range-number mono"
          aria-label={`${label} value`}
          min={min}
          max={max}
          step={step}
          value={inputText}
          placeholder="—"
          disabled={disabled}
          onChange={(event) => setInputText(event.currentTarget.value)}
          onKeyDown={(event) => handleNumberKeyDown(event.key)}
          onBlur={handleNumberBlur}
        />
        {unit ? <span className="unit-label">{unit}</span> : null}
      </div>
    </div>
  );
}
