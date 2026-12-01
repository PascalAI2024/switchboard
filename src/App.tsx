import { useEffect, useRef, useState } from "react";
import {
  lightingProfiles,
  lightingStatus,
  listDevices,
  listDiagnostics,
  listMonitors,
  openOpenRgbDownload,
} from "./lib/api";
import { formatError, formatVidPid } from "./lib/capabilities";
import { formatLightingRailMeta } from "./lib/lighting";
import { formatAllMonitorsCount, formatMonitorRailMeta } from "./lib/monitors";
import type {
  DeviceView,
  LightingControllerView,
  LightingStatus,
  ModuleDiagnostic,
  MonitorView,
} from "./lib/types";
import { AllMonitorsPane } from "./components/AllMonitorsPane";
import { DevicePane } from "./components/DevicePane";
import { LightingPane } from "./components/LightingPane";
import { MonitorPane } from "./components/MonitorPane";
import { RawHidView } from "./components/RawHidView";
import "./App.css";

type ActiveView = "all-monitors" | "monitor" | "device" | "lighting" | "raw-hid";

function App() {
  const [monitors, setMonitors] = useState<MonitorView[]>([]);
  const [loadingMonitors, setLoadingMonitors] = useState(true);
  const [monitorsError, setMonitorsError] = useState<string | null>(null);
  const [selectedMonitorId, setSelectedMonitorId] = useState<string | null>(null);
  const [monitorReloadKey, setMonitorReloadKey] = useState(0);

  const [devices, setDevices] = useState<DeviceView[]>([]);
  const [diagnostics, setDiagnostics] = useState<ModuleDiagnostic[]>([]);
  const [loadingDevices, setLoadingDevices] = useState(true);
  const [devicesError, setDevicesError] = useState<string | null>(null);
  const [selectedDeviceKey, setSelectedDeviceKey] = useState<string | null>(null);
  const [deviceReloadKey, setDeviceReloadKey] = useState(0);

  const [lighting, setLighting] = useState<LightingStatus | null>(null);
  const [profiles, setProfiles] = useState<string[]>([]);
  const [loadingLighting, setLoadingLighting] = useState(true);
  const [lightingError, setLightingError] = useState<string | null>(null);
  const [selectedLightingIndex, setSelectedLightingIndex] = useState<number | null>(null);
  const [lightingReloadKey, setLightingReloadKey] = useState(0);
  const [downloadError, setDownloadError] = useState<string | null>(null);

  const [activeView, setActiveView] = useState<ActiveView>("all-monitors");
  const userSelectedRef = useRef(false);

  useEffect(() => {
    let stale = false;
    listDiagnostics()
      .then((items) => {
        if (!stale) setDiagnostics(items);
      })
      .catch((err: unknown) => {
        if (!stale) {
          setDiagnostics([{ path: "modules", message: formatError(err) }]);
        }
      });
    return () => {
      stale = true;
    };
  }, []);

  useEffect(() => {
    let stale = false;
    listMonitors()
      .then((found) => {
        if (stale) {
          return;
        }
        setMonitors(found);
        setSelectedMonitorId((prev) => {
          if (prev && found.some((item) => item.id === prev)) {
            return prev;
          }
          return found[0]?.id ?? null;
        });
        if (!userSelectedRef.current && found.length === 1) {
          setActiveView("monitor");
        }
      })
      .catch((err: unknown) => {
        if (!stale) {
          setMonitorsError(formatError(err));
        }
      })
      .finally(() => {
        if (!stale) {
          setLoadingMonitors(false);
        }
      });

    return () => {
      stale = true;
    };
  }, [monitorReloadKey]);

  useEffect(() => {
    let stale = false;
    listDevices()
      .then((matched) => {
        if (stale) {
          return;
        }
        setDevices(matched);
        setSelectedDeviceKey((prev) => {
          if (prev && matched.some((item) => item.key === prev)) {
            return prev;
          }
          return matched[0]?.key ?? null;
        });
      })
      .catch((err: unknown) => {
        if (!stale) {
          setDevicesError(formatError(err));
        }
      })
      .finally(() => {
        if (!stale) {
          setLoadingDevices(false);
        }
      });

    return () => {
      stale = true;
    };
  }, [deviceReloadKey]);

  useEffect(() => {
    let stale = false;
    lightingStatus()
      .then((status) => {
        if (stale) {
          return;
        }
        setLighting(status);
        setLightingError(null);
        setSelectedLightingIndex((prev) => {
          if (prev !== null && status.controllers.some((item) => item.index === prev)) {
            return prev;
          }
          return status.controllers[0]?.index ?? null;
        });
        if (!status.running) {
          setProfiles([]);
          return;
        }
        return lightingProfiles()
          .then((list) => {
            if (!stale) {
              setProfiles(list);
            }
          })
          .catch(() => {
            if (!stale) {
              setProfiles([]);
            }
          });
      })
      .catch((err: unknown) => {
        if (!stale) {
          setLightingError(formatError(err));
        }
      })
      .finally(() => {
        if (!stale) {
          setLoadingLighting(false);
        }
      });

    return () => {
      stale = true;
    };
  }, [lightingReloadKey]);

  const selectedMonitor = monitors.find((item) => item.id === selectedMonitorId) ?? null;
  const selectedDevice = devices.find((item) => item.key === selectedDeviceKey) ?? null;
  const lightingControllers = lighting?.controllers ?? [];
  const selectedLightingController =
    lightingControllers.find((item) => item.index === selectedLightingIndex) ?? null;
  const allMonitorsKey = monitors.map((item) => `${item.id}:${item.ddc ? 1 : 0}`).join("|");

  function handleRefreshMonitors() {
    setLoadingMonitors(true);
    setMonitorsError(null);
    setMonitorReloadKey((key) => key + 1);
  }

  function handleRefreshDevices() {
    setLoadingDevices(true);
    setDevicesError(null);
    setDeviceReloadKey((key) => key + 1);
  }

  function handleRefreshLighting() {
    setLoadingLighting(true);
    setLightingError(null);
    setDownloadError(null);
    setLightingReloadKey((key) => key + 1);
  }

  function handleSelectAllMonitors() {
    userSelectedRef.current = true;
    setActiveView("all-monitors");
  }

  function handleSelectMonitor(id: string) {
    userSelectedRef.current = true;
    setSelectedMonitorId(id);
    setActiveView("monitor");
  }

  function handleSelectDevice(key: string) {
    userSelectedRef.current = true;
    setSelectedDeviceKey(key);
    setActiveView("device");
  }

  function handleSelectLighting(index: number) {
    userSelectedRef.current = true;
    setSelectedLightingIndex(index);
    setActiveView("lighting");
  }

  function handleControllerUpdated(updated: LightingControllerView) {
    setLighting((prev) => {
      if (prev === null) {
        return prev;
      }
      return {
        ...prev,
        controllers: prev.controllers.map((item) =>
          item.index === updated.index ? updated : item,
        ),
      };
    });
  }

  function handleInstallOpenRgb() {
    setDownloadError(null);
    void openOpenRgbDownload().catch((err: unknown) => {
      setDownloadError(formatError(err));
    });
  }

  function handleSelectRawHid() {
    userSelectedRef.current = true;
    setActiveView("raw-hid");
  }

  function renderRightPane() {
    if (activeView === "raw-hid") {
      return <RawHidView diagnostics={diagnostics} />;
    }

    if (activeView === "all-monitors") {
      if (loadingMonitors && monitors.length === 0) {
        return (
          <div className="empty-state" role="status">
            <p className="empty-title">Scanning attached monitors…</p>
          </div>
        );
      }
      return (
        <AllMonitorsPane key={allMonitorsKey} monitors={monitors} monitorsError={monitorsError} />
      );
    }

    if (activeView === "monitor") {
      if (selectedMonitor !== null) {
        return <MonitorPane key={selectedMonitor.id} monitor={selectedMonitor} />;
      }
      return (
        <AllMonitorsPane key={allMonitorsKey} monitors={monitors} monitorsError={monitorsError} />
      );
    }

    if (activeView === "lighting") {
      if (selectedLightingController !== null) {
        return (
          <LightingPane
            key={selectedLightingController.index}
            controller={selectedLightingController}
            profiles={profiles}
            refreshing={loadingLighting}
            onControllerUpdated={handleControllerUpdated}
            onRefresh={handleRefreshLighting}
          />
        );
      }
      if (lighting !== null && !lighting.running) {
        return (
          <div className="empty-state">
            <p className="empty-title">Lighting needs OpenRGB</p>
            <p className="empty-detail">
              Start OpenRGB with its SDK server enabled, or{" "}
              <button type="button" className="link-btn" onClick={handleInstallOpenRgb}>
                Install OpenRGB
              </button>
              .
            </p>
          </div>
        );
      }
      return (
        <div className="empty-state">
          <p className="empty-title">No lighting controllers available</p>
        </div>
      );
    }

    if (loadingDevices && devices.length === 0) {
      return (
        <div className="empty-state" role="status">
          <p className="empty-title">Scanning connected devices…</p>
        </div>
      );
    }

    if (devicesError !== null && devices.length === 0) {
      return (
        <div className="empty-state" role="alert">
          <p className="empty-title">Failed to list devices</p>
          <p className="empty-detail danger-text mono">{devicesError}</p>
          <div className="empty-actions">
            <button type="button" className="btn" onClick={handleRefreshDevices}>
              Retry
            </button>
            <button type="button" className="link-btn" onClick={handleSelectRawHid}>
              Open Raw HID
            </button>
          </div>
        </div>
      );
    }

    if (selectedDevice === null) {
      const diagCount = diagnostics.length;
      return (
        <div className="empty-state">
          <p className="empty-title">No supported devices connected</p>
          <p className="empty-detail">
            Inspect attached USB and HID interfaces in{" "}
            <button type="button" className="link-btn" onClick={handleSelectRawHid}>
              Raw HID
            </button>
            .
          </p>
          {diagCount > 0 ? (
            <p className="empty-detail danger-text">
              {diagCount} module {diagCount === 1 ? "file" : "files"} failed to load — view details
              in Raw HID.
            </p>
          ) : null}
        </div>
      );
    }

    return <DevicePane key={selectedDevice.key} device={selectedDevice} />;
  }

  const issueCount = diagnostics.length;

  return (
    <div className="shell">
      <aside className="rail" aria-label="Navigation">
        <div className="rail-body">
          <section className="rail-section" aria-labelledby="rail-monitors-heading">
            <div className="rail-section-header">
              <h2 id="rail-monitors-heading" className="section-label">
                Monitors
              </h2>
              <button
                type="button"
                className="rail-action"
                onClick={handleRefreshMonitors}
                disabled={loadingMonitors}
              >
                {loadingMonitors ? "…" : "Refresh"}
              </button>
            </div>
            <ul className="rail-list">
              <li>
                <button
                  type="button"
                  className={
                    activeView === "all-monitors" ? "rail-item rail-item-active" : "rail-item"
                  }
                  aria-current={activeView === "all-monitors" ? "page" : undefined}
                  onClick={handleSelectAllMonitors}
                >
                  <span className="rail-item-name">All monitors</span>
                  <span className="rail-item-meta mono">
                    {loadingMonitors && monitors.length === 0
                      ? "Scanning…"
                      : formatAllMonitorsCount(monitors)}
                  </span>
                </button>
              </li>
              {monitors.map((monitor) => {
                const active = activeView === "monitor" && monitor.id === selectedMonitorId;
                return (
                  <li key={monitor.id}>
                    <button
                      type="button"
                      className={active ? "rail-item rail-item-active" : "rail-item"}
                      aria-current={active ? "page" : undefined}
                      onClick={() => handleSelectMonitor(monitor.id)}
                    >
                      <span className="rail-item-name" title={monitor.name}>
                        {monitor.name}
                      </span>
                      <span className="rail-item-meta mono">{formatMonitorRailMeta(monitor)}</span>
                    </button>
                  </li>
                );
              })}
            </ul>
            {monitorsError !== null ? (
              <p className="rail-note danger-text" role="alert">
                {monitorsError}
              </p>
            ) : null}
          </section>

          <section className="rail-section" aria-labelledby="rail-devices-heading">
            <div className="rail-section-header">
              <h2 id="rail-devices-heading" className="section-label">
                Devices
              </h2>
              <button
                type="button"
                className="rail-action"
                onClick={handleRefreshDevices}
                disabled={loadingDevices}
              >
                {loadingDevices ? "…" : "Refresh"}
              </button>
            </div>
            {devices.length > 0 ? (
              <ul className="rail-list">
                {devices.map((device) => {
                  const active = activeView === "device" && device.key === selectedDeviceKey;
                  return (
                    <li key={device.key}>
                      <button
                        type="button"
                        className={active ? "rail-item rail-item-active" : "rail-item"}
                        aria-current={active ? "page" : undefined}
                        onClick={() => handleSelectDevice(device.key)}
                      >
                        <span className="rail-item-name" title={device.name}>
                          {device.name}
                        </span>
                        <span className="rail-item-meta mono">
                          {formatVidPid(device.vendorId, device.productId)}
                        </span>
                      </button>
                    </li>
                  );
                })}
              </ul>
            ) : null}
          </section>

          <section className="rail-section" aria-labelledby="rail-lighting-heading">
            <div className="rail-section-header">
              <h2 id="rail-lighting-heading" className="section-label">
                Lighting
              </h2>
              <button
                type="button"
                className="rail-action"
                onClick={handleRefreshLighting}
                disabled={loadingLighting}
              >
                {loadingLighting ? "…" : "Refresh"}
              </button>
            </div>
            {lighting === null && loadingLighting ? (
              <p className="rail-note muted">Checking OpenRGB…</p>
            ) : lighting !== null && !lighting.running ? (
              <p className="rail-note muted">
                Lighting needs OpenRGB ·{" "}
                <button type="button" className="link-btn" onClick={handleInstallOpenRgb}>
                  Install OpenRGB
                </button>
              </p>
            ) : lightingControllers.length > 0 ? (
              <ul className="rail-list">
                {lightingControllers.map((controller) => {
                  const active =
                    activeView === "lighting" && controller.index === selectedLightingIndex;
                  return (
                    <li key={controller.index}>
                      <button
                        type="button"
                        className={active ? "rail-item rail-item-active" : "rail-item"}
                        aria-current={active ? "page" : undefined}
                        onClick={() => handleSelectLighting(controller.index)}
                      >
                        <span className="rail-item-name" title={controller.name}>
                          {controller.name}
                        </span>
                        <span className="rail-item-meta mono">
                          {formatLightingRailMeta(controller)}
                        </span>
                      </button>
                    </li>
                  );
                })}
              </ul>
            ) : lighting !== null ? (
              <p className="rail-note muted">No lighting devices</p>
            ) : null}
            {lightingError !== null ? (
              <p className="rail-note danger-text" role="alert">
                {lightingError}
              </p>
            ) : null}
            {downloadError !== null ? (
              <p className="rail-note danger-text" role="alert">
                {downloadError}
              </p>
            ) : null}
          </section>
        </div>

        <footer className="rail-footer">
          <button
            type="button"
            className={
              activeView === "raw-hid" ? "rail-footer-link rail-item-active" : "rail-footer-link"
            }
            aria-current={activeView === "raw-hid" ? "page" : undefined}
            onClick={handleSelectRawHid}
          >
            <span>Raw HID</span>
            {issueCount > 0 ? (
              <span className="rail-issue-count">
                {issueCount} {issueCount === 1 ? "issue" : "issues"}
              </span>
            ) : null}
          </button>
        </footer>
      </aside>

      <main className="pane">{renderRightPane()}</main>
    </div>
  );
}

export default App;
