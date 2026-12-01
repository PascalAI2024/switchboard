import { useEffect, useState } from "react";
import { listDevices, listDiagnostics } from "./lib/api";
import { formatError, formatVidPid } from "./lib/capabilities";
import type { DeviceView, ModuleDiagnostic } from "./lib/types";
import { DevicePane } from "./components/DevicePane";
import { RawHidView } from "./components/RawHidView";
import "./App.css";

type ActiveView = "device" | "raw-hid";

function App() {
  const [devices, setDevices] = useState<DeviceView[]>([]);
  const [diagnostics, setDiagnostics] = useState<ModuleDiagnostic[]>([]);
  const [loadingDevices, setLoadingDevices] = useState(true);
  const [devicesError, setDevicesError] = useState<string | null>(null);
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const [activeView, setActiveView] = useState<ActiveView>("device");
  const [reloadKey, setReloadKey] = useState(0);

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
    listDevices()
      .then((matched) => {
        if (stale) {
          return;
        }
        setDevices(matched);
        setSelectedKey((prev) => {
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
  }, [reloadKey]);

  const selectedDevice = devices.find((item) => item.key === selectedKey) ?? null;

  function handleRefreshDevices() {
    setLoadingDevices(true);
    setDevicesError(null);
    setReloadKey((key) => key + 1);
  }

  function handleSelectDevice(key: string) {
    setSelectedKey(key);
    setActiveView("device");
  }

  function renderRightPane() {
    if (activeView === "raw-hid") {
      return <RawHidView diagnostics={diagnostics} />;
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
            <button type="button" className="link-btn" onClick={() => setActiveView("raw-hid")}>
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
            <button type="button" className="link-btn" onClick={() => setActiveView("raw-hid")}>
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
          <div className="rail-monitors-slot" data-slot="monitors" />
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
                  const active = activeView === "device" && device.key === selectedKey;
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
        </div>

        <footer className="rail-footer">
          <button
            type="button"
            className={
              activeView === "raw-hid" ? "rail-footer-link rail-item-active" : "rail-footer-link"
            }
            aria-current={activeView === "raw-hid" ? "page" : undefined}
            onClick={() => setActiveView("raw-hid")}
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
