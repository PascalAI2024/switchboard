import { useCallback, useEffect, useState } from "react";
import { readMonitor, setMonitorVcp } from "../lib/api";
import { formatError, formatProvenance } from "../lib/capabilities";
import type { ValueProvenance } from "../lib/capabilities";
import {
  VCP_BRIGHTNESS,
  VCP_CONTRAST,
  VCP_INPUT_SOURCE,
  formatInputSwitchPrompt,
  formatMonitorHeaderMeta,
} from "../lib/monitors";
import type { InputOptionView, MonitorView, VcpValue } from "../lib/types";
import { RangeControl } from "./RangeControl";

interface MonitorPaneProps {
  monitor: MonitorView;
}

interface MonitorRowState {
  value: number | null;
  max: number;
  provenance: ValueProvenance;
  writing: boolean;
  error: string | null;
  revision: number;
}

interface MonitorRows {
  brightness: MonitorRowState;
  contrast: MonitorRowState;
  input: MonitorRowState;
}

function makeInitialRow(loading: boolean, defaultMax: number): MonitorRowState {
  return {
    value: null,
    max: defaultMax,
    provenance: loading ? "loading" : "unknown",
    writing: false,
    error: null,
    revision: 0,
  };
}

function makeInitialRows(loading: boolean): MonitorRows {
  return {
    brightness: makeInitialRow(loading, 100),
    contrast: makeInitialRow(loading, 100),
    input: makeInitialRow(loading, 0),
  };
}

function applyReading(prev: MonitorRowState, reading: VcpValue | null): MonitorRowState {
  if (reading === null) {
    return {
      ...prev,
      value: null,
      provenance: "unknown",
      writing: false,
      error: null,
      revision: prev.revision + 1,
    };
  }
  return {
    value: reading.current,
    max: reading.max > 0 ? reading.max : prev.max,
    provenance: "device",
    writing: false,
    error: null,
    revision: prev.revision + 1,
  };
}

export function MonitorPane({ monitor }: MonitorPaneProps) {
  const [rows, setRows] = useState<MonitorRows>(() => makeInitialRows(monitor.ddc));
  const [inputOptions, setInputOptions] = useState<InputOptionView[]>([]);
  const [pendingInput, setPendingInput] = useState<InputOptionView | null>(null);
  const [readError, setReadError] = useState<string | null>(null);
  const [reading, setReading] = useState<boolean>(monitor.ddc);
  const [readCycle, setReadCycle] = useState(0);

  useEffect(() => {
    if (!monitor.ddc && readCycle === 0) {
      return;
    }

    let cancelled = false;
    readMonitor(monitor.id)
      .then((state) => {
        if (cancelled) {
          return;
        }
        setRows((prev) => ({
          brightness: applyReading(prev.brightness, state.brightness),
          contrast: applyReading(prev.contrast, state.contrast),
          input: applyReading(prev.input, state.input),
        }));
        setInputOptions(state.inputOptions);
        setReadError(null);
      })
      .catch((err: unknown) => {
        if (cancelled) {
          return;
        }
        const message = formatError(err);
        setReadError(message);
        setRows((prev) => ({
          brightness: {
            ...prev.brightness,
            provenance: prev.brightness.value === null ? "unknown" : prev.brightness.provenance,
            writing: false,
            revision: prev.brightness.revision + 1,
          },
          contrast: {
            ...prev.contrast,
            provenance: prev.contrast.value === null ? "unknown" : prev.contrast.provenance,
            writing: false,
            revision: prev.contrast.revision + 1,
          },
          input: {
            ...prev.input,
            provenance: prev.input.value === null ? "unknown" : prev.input.provenance,
            writing: false,
            revision: prev.input.revision + 1,
          },
        }));
      })
      .finally(() => {
        if (!cancelled) {
          setReading(false);
        }
      });

    return () => {
      cancelled = true;
    };
  }, [monitor.id, monitor.ddc, readCycle]);

  const handleWriteContinuous = useCallback(
    (field: "brightness" | "contrast", code: number, nextValue: number) => {
      setRows((prev) => {
        if (prev[field].writing) {
          return prev;
        }
        return {
          ...prev,
          [field]: {
            ...prev[field],
            writing: true,
          },
        };
      });

      setMonitorVcp(monitor.id, code, nextValue, false)
        .then((confirmed) => {
          setRows((prev) => {
            const current = prev[field];
            return {
              ...prev,
              [field]: {
                value: confirmed.current,
                max: confirmed.max > 0 ? confirmed.max : current.max,
                provenance: "session",
                writing: false,
                error: null,
                revision: current.revision + 1,
              },
            };
          });
        })
        .catch((err: unknown) => {
          const message = formatError(err);
          setRows((prev) => {
            const current = prev[field];
            return {
              ...prev,
              [field]: {
                ...current,
                writing: false,
                error: message,
                revision: current.revision + 1,
              },
            };
          });
        });
    },
    [monitor.id],
  );

  function handleSelectInput(rawValue: string) {
    const parsed = Number(rawValue);
    if (!Number.isFinite(parsed)) {
      return;
    }
    if (parsed === rows.input.value) {
      setPendingInput(null);
      return;
    }
    const matched = inputOptions.find((option) => option.value === parsed) ?? null;
    setPendingInput(matched);
  }

  function handleConfirmInputSwitch() {
    if (pendingInput === null || rows.input.writing) {
      return;
    }
    const target = pendingInput;
    setRows((prev) => ({
      ...prev,
      input: {
        ...prev.input,
        writing: true,
      },
    }));

    setMonitorVcp(monitor.id, VCP_INPUT_SOURCE, target.value, true)
      .then((confirmed) => {
        setPendingInput(null);
        setRows((prev) => ({
          ...prev,
          input: {
            value: confirmed.current,
            max: confirmed.max,
            provenance: "session",
            writing: false,
            error: null,
            revision: prev.input.revision + 1,
          },
        }));
      })
      .catch((err: unknown) => {
        const message = formatError(err);
        setPendingInput(null);
        setRows((prev) => ({
          ...prev,
          input: {
            ...prev.input,
            writing: false,
            error: message,
            revision: prev.input.revision + 1,
          },
        }));
      });
  }

  function handleRefresh() {
    setPendingInput(null);
    setReadError(null);
    setReading(true);
    setRows(makeInitialRows(true));
    setReadCycle((count) => count + 1);
  }

  const anyWriting = rows.brightness.writing || rows.contrast.writing || rows.input.writing;
  const headerMeta = formatMonitorHeaderMeta(monitor);
  const selectedInputValue =
    pendingInput !== null
      ? String(pendingInput.value)
      : rows.input.value === null
        ? ""
        : String(rows.input.value);

  return (
    <section className="pane-content" aria-label={monitor.name}>
      <header className="pane-header">
        <div className="pane-header-main">
          <h1 className="pane-title">{monitor.name}</h1>
          <p className="pane-meta mono">{headerMeta}</p>
        </div>
        <button
          type="button"
          className="btn"
          disabled={reading || anyWriting}
          onClick={handleRefresh}
        >
          {reading ? "Reading…" : "Refresh"}
        </button>
      </header>

      {readError !== null ? (
        <div className="diagnostic-block" role="alert">
          <p className="diagnostic-title">Failed to read monitor</p>
          <p className="diagnostic-detail mono">{readError}</p>
        </div>
      ) : null}

      <div className="cap-list">
        <div className="cap-row">
          <div className="cap-label">Brightness</div>
          <div className="cap-body">
            <div className="cap-control-line">
              <RangeControl
                key={rows.brightness.revision}
                label="Brightness"
                min={0}
                max={rows.brightness.max}
                step={1}
                value={rows.brightness.value}
                disabled={rows.brightness.writing}
                onCommit={(next) => handleWriteContinuous("brightness", VCP_BRIGHTNESS, next)}
              />
              <span
                className={rows.brightness.writing ? "spinner spinner-visible" : "spinner"}
                role={rows.brightness.writing ? "status" : undefined}
                aria-label={rows.brightness.writing ? "Writing brightness" : undefined}
                aria-hidden={!rows.brightness.writing}
              />
            </div>
            <p className="provenance">{formatProvenance(rows.brightness.provenance)}</p>
            {rows.brightness.error !== null ? (
              <p className="cap-error" role="alert">
                {rows.brightness.error}
              </p>
            ) : null}
          </div>
        </div>

        <div className="cap-row">
          <div className="cap-label">Contrast</div>
          <div className="cap-body">
            <div className="cap-control-line">
              <RangeControl
                key={rows.contrast.revision}
                label="Contrast"
                min={0}
                max={rows.contrast.max}
                step={1}
                value={rows.contrast.value}
                disabled={rows.contrast.writing}
                onCommit={(next) => handleWriteContinuous("contrast", VCP_CONTRAST, next)}
              />
              <span
                className={rows.contrast.writing ? "spinner spinner-visible" : "spinner"}
                role={rows.contrast.writing ? "status" : undefined}
                aria-label={rows.contrast.writing ? "Writing contrast" : undefined}
                aria-hidden={!rows.contrast.writing}
              />
            </div>
            <p className="provenance">{formatProvenance(rows.contrast.provenance)}</p>
            {rows.contrast.error !== null ? (
              <p className="cap-error" role="alert">
                {rows.contrast.error}
              </p>
            ) : null}
          </div>
        </div>

        <div className="cap-row">
          <div className="cap-label">Input source</div>
          <div className="cap-body">
            <div className="cap-control-line">
              <select
                className="select"
                aria-label="Input source"
                value={selectedInputValue}
                disabled={rows.input.writing || inputOptions.length === 0}
                onChange={(event) => handleSelectInput(event.currentTarget.value)}
              >
                {selectedInputValue === "" ? (
                  <option value="" disabled>
                    —
                  </option>
                ) : null}
                {inputOptions.map((option) => (
                  <option key={option.value} value={String(option.value)}>
                    {option.label}
                  </option>
                ))}
              </select>
              <span
                className={rows.input.writing ? "spinner spinner-visible" : "spinner"}
                role={rows.input.writing ? "status" : undefined}
                aria-label={rows.input.writing ? "Switching input source" : undefined}
                aria-hidden={!rows.input.writing}
              />
            </div>
            <p className="provenance">{formatProvenance(rows.input.provenance)}</p>
            {pendingInput !== null ? (
              <div className="confirm-inline" role="region" aria-label="Confirm input switch">
                <p className="confirm-text">
                  {formatInputSwitchPrompt(monitor.name, pendingInput.label)}
                </p>
                <div className="confirm-actions">
                  <button
                    type="button"
                    className="btn btn-danger"
                    disabled={rows.input.writing}
                    onClick={handleConfirmInputSwitch}
                  >
                    Switch
                  </button>
                  <button
                    type="button"
                    className="btn"
                    disabled={rows.input.writing}
                    onClick={() => setPendingInput(null)}
                  >
                    Cancel
                  </button>
                </div>
              </div>
            ) : null}
            {rows.input.error !== null ? (
              <p className="cap-error" role="alert">
                {rows.input.error}
              </p>
            ) : null}
          </div>
        </div>
      </div>
    </section>
  );
}
