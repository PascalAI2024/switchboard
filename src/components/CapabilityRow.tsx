import { useEffect, useRef, useState } from "react";
import {
  controlFor,
  formatCapabilityValue,
  formatProvenance,
  snapToStep,
} from "../lib/capabilities";
import type { ValueProvenance } from "../lib/capabilities";
import type { CapabilityView } from "../lib/types";

export interface CapabilityState {
  value: number | null;
  provenance: ValueProvenance;
  writing: boolean;
  error: string | null;
  revision: number;
}

interface CapabilityRowProps {
  capability: CapabilityView;
  state: CapabilityState;
  onWrite: (capabilityId: string, nextValue: number) => void;
}

interface RangeControlProps {
  capability: CapabilityView;
  value: number | null;
  disabled: boolean;
  onCommit: (nextValue: number) => void;
}

// The draft state starts from `value`; the parent remounts this control (key = revision)
// whenever a read or write settles, so the draft never has to be synced in an effect.
function RangeControl({ capability, value, disabled, onCommit }: RangeControlProps) {
  const min = capability.min ?? 0;
  const max = capability.max ?? 100;
  const step = capability.step ?? 1;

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
        aria-label={capability.label}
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
          aria-label={`${capability.label} value`}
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
        {capability.unit ? <span className="unit-label">{capability.unit}</span> : null}
      </div>
    </div>
  );
}

export function CapabilityRow({ capability, state, onWrite }: CapabilityRowProps) {
  const kind = controlFor(capability);
  const { value, provenance, writing, error, revision } = state;

  function commit(nextValue: number) {
    if (writing) {
      return;
    }
    onWrite(capability.id, nextValue);
  }

  function renderControl() {
    switch (kind) {
      case "range":
        return (
          <RangeControl
            key={revision}
            capability={capability}
            value={value}
            disabled={writing}
            onCommit={commit}
          />
        );

      case "segmented": {
        const options = capability.values ?? [];
        return (
          <div className="control-inline">
            <div className="segmented" role="radiogroup" aria-label={capability.label}>
              {options.map((option) => {
                const selected = value === option.value;
                return (
                  <button
                    key={option.value}
                    type="button"
                    role="radio"
                    aria-checked={selected}
                    className={selected ? "segmented-btn segmented-btn-active" : "segmented-btn"}
                    disabled={writing}
                    onClick={() => {
                      if (!selected || error !== null) {
                        commit(option.value);
                      }
                    }}
                  >
                    {option.label}
                  </button>
                );
              })}
            </div>
            {value === null ? <span className="unknown-value mono">—</span> : null}
          </div>
        );
      }

      case "select": {
        const options = capability.values ?? [];
        return (
          <select
            className="select"
            aria-label={capability.label}
            value={value === null ? "" : String(value)}
            disabled={writing}
            onChange={(event) => {
              const parsed = Number(event.currentTarget.value);
              if (Number.isFinite(parsed)) {
                commit(parsed);
              }
            }}
          >
            {value === null ? (
              <option value="" disabled>
                —
              </option>
            ) : null}
            {options.map((option) => (
              <option key={option.value} value={String(option.value)}>
                {option.label}
              </option>
            ))}
          </select>
        );
      }

      case "switch": {
        const checked = value === 1;
        return (
          <div className="control-inline">
            <button
              type="button"
              role="switch"
              aria-label={capability.label}
              aria-checked={checked}
              className={checked ? "switch switch-on" : "switch"}
              disabled={writing}
              onClick={() => commit(checked ? 0 : 1)}
            >
              <span className="switch-thumb" />
            </button>
            <span className="switch-state">{value === null ? "—" : checked ? "On" : "Off"}</span>
          </div>
        );
      }

      case "text":
        return (
          <span className="readonly-value mono">{formatCapabilityValue(capability, value)}</span>
        );
    }
  }

  return (
    <div className="cap-row">
      <div className="cap-label">{capability.label}</div>
      <div className="cap-body">
        <div className="cap-control-line">
          {renderControl()}
          <span
            className={writing ? "spinner spinner-visible" : "spinner"}
            role={writing ? "status" : undefined}
            aria-label={writing ? "Writing setting" : undefined}
            aria-hidden={!writing}
          />
        </div>
        <p className="provenance">{formatProvenance(provenance)}</p>
        {error !== null ? (
          <p className="cap-error" role="alert">
            {error}
          </p>
        ) : null}
      </div>
    </div>
  );
}
