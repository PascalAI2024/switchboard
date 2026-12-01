import { controlFor, formatCapabilityValue, formatProvenance } from "../lib/capabilities";
import type { ValueProvenance } from "../lib/capabilities";
import type { CapabilityView } from "../lib/types";
import { RangeControl } from "./RangeControl";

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
            label={capability.label}
            min={capability.min ?? 0}
            max={capability.max ?? 100}
            step={capability.step ?? 1}
            unit={capability.unit}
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
