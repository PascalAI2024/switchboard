import { useCallback, useEffect, useState } from "react";
import {
  readMonitor,
  residentStatus,
  setAllMonitors,
  setResidentAutostart,
  startResident,
  stopResident,
} from "../lib/api";
import { formatError, formatProvenance } from "../lib/capabilities";
import type { ValueProvenance } from "../lib/capabilities";
import {
  DEFAULT_RESIDENT_HOTKEYS,
  RESIDENT_CONFIG_PATH,
  VCP_BRIGHTNESS,
  VCP_CONTRAST,
  consensusPercent,
  formatAllMonitorsCount,
  formatAllMonitorsWriteSummary,
  formatResidentStatusText,
  valueToPercent,
} from "../lib/monitors";
import type { MonitorView, ResidentStatus, SkippedMonitor, VcpValue } from "../lib/types";
import { RangeControl } from "./RangeControl";

interface AllMonitorsPaneProps {
  monitors: MonitorView[];
  monitorsError?: string | null;
}

interface AllMonitorRowState {
  value: number | null;
  provenance: ValueProvenance;
  note: string | null;
  writing: boolean;
  error: string | null;
  skipped: SkippedMonitor[];
  revision: number;
}

interface AllMonitorRows {
  brightness: AllMonitorRowState;
  contrast: AllMonitorRowState;
}

function makeInitialRow(loading: boolean): AllMonitorRowState {
  return {
    value: null,
    provenance: loading ? "loading" : "unknown",
    note: null,
    writing: false,
    error: null,
    skipped: [],
    revision: 0,
  };
}

function makeInitialRows(hasDdc: boolean): AllMonitorRows {
  return {
    brightness: makeInitialRow(hasDdc),
    contrast: makeInitialRow(hasDdc),
  };
}

function applyConsensus(
  prev: AllMonitorRowState,
  readings: ReadonlyArray<VcpValue | null>,
): AllMonitorRowState {
  const agreed = consensusPercent(readings);
  if (agreed !== null) {
    return {
      value: agreed,
      provenance: "device",
      note: null,
      writing: false,
      error: null,
      skipped: [],
      revision: prev.revision + 1,
    };
  }

  const unread = readings.filter((item) => valueToPercent(item) === null).length;
  return {
    value: null,
    provenance: "unknown",
    note:
      unread > 0
        ? `could not read ${unread} of ${readings.length} monitors`
        : "monitors have different values",
    writing: false,
    error: null,
    skipped: [],
    revision: prev.revision + 1,
  };
}

export function AllMonitorsPane({ monitors, monitorsError = null }: AllMonitorsPaneProps) {
  const hasDdc = monitors.some((item) => item.ddc);
  const [rows, setRows] = useState<AllMonitorRows>(() => makeInitialRows(hasDdc));
  const [readingMonitors, setReadingMonitors] = useState<boolean>(hasDdc);
  const [resident, setResident] = useState<ResidentStatus | null>(null);
  const [loadingResident, setLoadingResident] = useState(true);
  const [residentBusy, setResidentBusy] = useState(false);
  const [autostartBusy, setAutostartBusy] = useState(false);
  const [residentError, setResidentError] = useState<string | null>(null);
  const [autostartError, setAutostartError] = useState<string | null>(null);
  const [refreshCycle, setRefreshCycle] = useState(0);

  useEffect(() => {
    let cancelled = false;
    const ddcMonitors = monitors.filter((item) => item.ddc);

    if (ddcMonitors.length > 0) {
      Promise.allSettled(ddcMonitors.map((item) => readMonitor(item.id)))
        .then((settled) => {
          if (cancelled) {
            return;
          }
          const brightnessReadings: Array<VcpValue | null> = [];
          const contrastReadings: Array<VcpValue | null> = [];
          for (const outcome of settled) {
            if (outcome.status === "fulfilled") {
              brightnessReadings.push(outcome.value.brightness);
              contrastReadings.push(outcome.value.contrast);
            } else {
              brightnessReadings.push(null);
              contrastReadings.push(null);
            }
          }
          setRows((prev) => ({
            brightness: applyConsensus(prev.brightness, brightnessReadings),
            contrast: applyConsensus(prev.contrast, contrastReadings),
          }));
        })
        .finally(() => {
          if (!cancelled) {
            setReadingMonitors(false);
          }
        });
    }

    residentStatus()
      .then((status) => {
        if (!cancelled) {
          setResident(status);
          setResidentError(null);
        }
      })
      .catch((err: unknown) => {
        if (!cancelled) {
          setResidentError(formatError(err));
        }
      })
      .finally(() => {
        if (!cancelled) {
          setLoadingResident(false);
        }
      });

    return () => {
      cancelled = true;
    };
  }, [monitors, refreshCycle]);

  const handleWriteAll = useCallback(
    (field: "brightness" | "contrast", code: number, percent: number) => {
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

      setAllMonitors(code, percent)
        .then((result) => {
          const updatedAny = result.results.length > 0;
          setRows((prev) => {
            const current = prev[field];
            return {
              ...prev,
              [field]: {
                value: updatedAny ? percent : current.value,
                provenance: updatedAny ? "session" : current.provenance,
                note: updatedAny ? formatAllMonitorsWriteSummary(result) : current.note,
                writing: false,
                error: null,
                skipped: result.skipped,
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
                skipped: [],
                revision: current.revision + 1,
              },
            };
          });
        });
    },
    [],
  );

  function handleStartResident() {
    if (residentBusy) {
      return;
    }
    setResidentBusy(true);
    setResidentError(null);
    startResident()
      .then(() => residentStatus())
      .then((status) => {
        setResident(status);
      })
      .catch((err: unknown) => {
        setResidentError(formatError(err));
      })
      .finally(() => {
        setResidentBusy(false);
      });
  }

  function handleStopResident() {
    if (residentBusy) {
      return;
    }
    setResidentBusy(true);
    setResidentError(null);
    stopResident()
      .then(() => residentStatus())
      .then((status) => {
        setResident(status);
      })
      .catch((err: unknown) => {
        setResidentError(formatError(err));
      })
      .finally(() => {
        setResidentBusy(false);
      });
  }

  function handleToggleAutostart() {
    if (autostartBusy || resident === null) {
      return;
    }
    const nextEnabled = !resident.autostart;
    setAutostartBusy(true);
    setAutostartError(null);
    setResidentAutostart(nextEnabled)
      .then(() => residentStatus())
      .then((status) => {
        setResident(status);
      })
      .catch((err: unknown) => {
        setAutostartError(formatError(err));
      })
      .finally(() => {
        setAutostartBusy(false);
      });
  }

  function handleRefresh() {
    setRows(makeInitialRows(hasDdc));
    setReadingMonitors(hasDdc);
    setLoadingResident(true);
    setResidentError(null);
    setAutostartError(null);
    setRefreshCycle((count) => count + 1);
  }

  const anyBusy =
    readingMonitors ||
    loadingResident ||
    rows.brightness.writing ||
    rows.contrast.writing ||
    residentBusy ||
    autostartBusy;

  const autostartChecked = resident?.autostart ?? false;
  const autostartDisabled =
    autostartBusy || resident === null || (!resident.installed && !resident.autostart);

  function renderPercentRow(
    label: string,
    field: "brightness" | "contrast",
    code: number,
    row: AllMonitorRowState,
  ) {
    const provenanceText = row.note ?? formatProvenance(row.provenance);
    return (
      <div className="cap-row">
        <div className="cap-label">{label}</div>
        <div className="cap-body">
          <div className="cap-control-line">
            <RangeControl
              key={row.revision}
              label={`All monitors ${label.toLowerCase()}`}
              min={0}
              max={100}
              step={1}
              unit="%"
              value={row.value}
              disabled={row.writing || monitors.length === 0}
              onCommit={(next) => handleWriteAll(field, code, next)}
            />
            <span
              className={row.writing ? "spinner spinner-visible" : "spinner"}
              role={row.writing ? "status" : undefined}
              aria-label={row.writing ? `Writing ${label.toLowerCase()}` : undefined}
              aria-hidden={!row.writing}
            />
          </div>
          <p className="provenance">{provenanceText}</p>
          {row.error !== null ? (
            <p className="cap-error" role="alert">
              {row.error}
            </p>
          ) : null}
          {row.skipped.length > 0 ? (
            <ul className="skipped-list" role="alert">
              {row.skipped.map((item) => (
                <li key={item.id} className="cap-error">
                  Skipped {item.name}: {item.error}
                </li>
              ))}
            </ul>
          ) : null}
        </div>
      </div>
    );
  }

  return (
    <section className="pane-content" aria-label="All monitors">
      <header className="pane-header">
        <div className="pane-header-main">
          <h1 className="pane-title">All monitors</h1>
          <p className="pane-meta mono">{formatAllMonitorsCount(monitors)}</p>
        </div>
        <button type="button" className="btn" disabled={anyBusy} onClick={handleRefresh}>
          {readingMonitors || loadingResident ? "Reading…" : "Refresh"}
        </button>
      </header>

      {monitorsError !== null ? (
        <div className="diagnostic-block" role="alert">
          <p className="diagnostic-title">Failed to list monitors</p>
          <p className="diagnostic-detail mono">{monitorsError}</p>
        </div>
      ) : null}

      <div className="cap-list">
        {renderPercentRow("Brightness", "brightness", VCP_BRIGHTNESS, rows.brightness)}
        {renderPercentRow("Contrast", "contrast", VCP_CONTRAST, rows.contrast)}
      </div>

      <section className="pane-section" aria-labelledby="resident-section-heading">
        <div className="pane-section-heading">
          <h2 id="resident-section-heading" className="section-label">
            Resident
          </h2>
        </div>

        <div className="cap-list">
          <div className="cap-row">
            <div className="cap-label">Status</div>
            <div className="cap-body">
              <div className="cap-control-line">
                <div className="control-inline">
                  <span className="resident-status-text">
                    {formatResidentStatusText(resident, loadingResident)}
                  </span>
                  {resident?.installed ? (
                    resident.running ? (
                      <button
                        type="button"
                        className="btn"
                        disabled={residentBusy}
                        onClick={handleStopResident}
                      >
                        Stop
                      </button>
                    ) : (
                      <button
                        type="button"
                        className="btn"
                        disabled={residentBusy}
                        onClick={handleStartResident}
                      >
                        Start
                      </button>
                    )
                  ) : null}
                </div>
                <span
                  className={residentBusy ? "spinner spinner-visible" : "spinner"}
                  role={residentBusy ? "status" : undefined}
                  aria-label={residentBusy ? "Updating resident" : undefined}
                  aria-hidden={!residentBusy}
                />
              </div>
              <p className="provenance">
                {resident !== null && !resident.installed
                  ? "switchboard-resident.exe was not found next to Switchboard"
                  : "optional tray process for global brightness hotkeys"}
              </p>
              {residentError !== null ? (
                <p className="cap-error" role="alert">
                  {residentError}
                </p>
              ) : null}
            </div>
          </div>

          <div className="cap-row">
            <div className="cap-label">Start at sign-in</div>
            <div className="cap-body">
              <div className="cap-control-line">
                <div className="control-inline">
                  <button
                    type="button"
                    role="switch"
                    aria-label="Start at sign-in"
                    aria-checked={autostartChecked}
                    className={autostartChecked ? "switch switch-on" : "switch"}
                    disabled={autostartDisabled}
                    onClick={handleToggleAutostart}
                  >
                    <span className="switch-thumb" />
                  </button>
                  <span className="switch-state">
                    {resident === null ? "—" : autostartChecked ? "On" : "Off"}
                  </span>
                </div>
                <span
                  className={autostartBusy ? "spinner spinner-visible" : "spinner"}
                  role={autostartBusy ? "status" : undefined}
                  aria-label={autostartBusy ? "Updating sign-in setting" : undefined}
                  aria-hidden={!autostartBusy}
                />
              </div>
              <p className="provenance">launches switchboard-resident.exe when you sign in</p>
              {autostartError !== null ? (
                <p className="cap-error" role="alert">
                  {autostartError}
                </p>
              ) : null}
            </div>
          </div>

          <div className="cap-row">
            <div className="cap-label">Default hotkeys</div>
            <div className="cap-body">
              <ul className="hotkey-list">
                {DEFAULT_RESIDENT_HOTKEYS.map((item) => (
                  <li key={item.keys} className="hotkey-item">
                    <span className="hotkey-keys mono">{item.keys}</span>
                    <span className="muted">{item.action}</span>
                  </li>
                ))}
              </ul>
              <p className="provenance">
                Configure custom bindings in <span className="mono">{RESIDENT_CONFIG_PATH}</span>.
              </p>
            </div>
          </div>
        </div>
      </section>
    </section>
  );
}
