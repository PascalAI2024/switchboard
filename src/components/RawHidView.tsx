import { useEffect, useMemo, useState } from "react";
import { listHidDevices } from "../lib/api";
import { formatError, formatHex16, formatVidPid } from "../lib/capabilities";
import type { HidDeviceInfo, ModuleDiagnostic } from "../lib/types";

interface DeviceGroup {
  key: string;
  vendorId: number;
  productId: number;
  product: string | null;
  manufacturer: string | null;
  bus: string;
  serialPresent: boolean;
  interfaces: HidDeviceInfo[];
}

interface RawHidViewProps {
  diagnostics: ModuleDiagnostic[];
}

function formatUsage(usagePage: number, usage: number): string {
  return `${formatHex16(usagePage)}:${formatHex16(usage)}`;
}

function formatInterfaceNumber(interfaceNumber: number): string {
  return interfaceNumber < 0 ? "—" : String(interfaceNumber);
}

function interfaceKey(iface: HidDeviceInfo): string {
  return `${iface.path}:${iface.interfaceNumber}:${iface.usagePage}:${iface.usage}`;
}

function compareInterfaces(a: HidDeviceInfo, b: HidDeviceInfo): number {
  if (a.interfaceNumber !== b.interfaceNumber) {
    return a.interfaceNumber - b.interfaceNumber;
  }
  if (a.usagePage !== b.usagePage) {
    return a.usagePage - b.usagePage;
  }
  return a.usage - b.usage;
}

function groupDevices(devices: HidDeviceInfo[]): DeviceGroup[] {
  const groups = new Map<string, DeviceGroup>();

  for (const device of devices) {
    const key = formatVidPid(device.vendorId, device.productId);
    const existing = groups.get(key);
    if (existing) {
      if (!existing.product && device.product) {
        existing.product = device.product;
      }
      if (!existing.manufacturer && device.manufacturer) {
        existing.manufacturer = device.manufacturer;
      }
      if (existing.bus === "unknown" && device.bus !== "unknown") {
        existing.bus = device.bus;
      }
      existing.serialPresent = existing.serialPresent || device.serialPresent;
      existing.interfaces.push(device);
    } else {
      groups.set(key, {
        key,
        vendorId: device.vendorId,
        productId: device.productId,
        product: device.product,
        manufacturer: device.manufacturer,
        bus: device.bus,
        serialPresent: device.serialPresent,
        interfaces: [device],
      });
    }
  }

  const sorted = Array.from(groups.values());
  sorted.sort((a, b) => a.vendorId - b.vendorId || a.productId - b.productId);
  for (const group of sorted) {
    group.interfaces.sort(compareInterfaces);
  }
  return sorted;
}

export function RawHidView({ diagnostics }: RawHidViewProps) {
  const [devices, setDevices] = useState<HidDeviceInfo[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [reloadKey, setReloadKey] = useState(0);

  useEffect(() => {
    let stale = false;
    listHidDevices()
      .then((result) => {
        if (!stale) setDevices(result);
      })
      .catch((err: unknown) => {
        if (!stale) setError(formatError(err));
      })
      .finally(() => {
        if (!stale) setLoading(false);
      });
    return () => {
      stale = true;
    };
  }, [reloadKey]);

  const groups = useMemo(() => groupDevices(devices), [devices]);

  function handleRefresh() {
    setLoading(true);
    setError(null);
    setReloadKey((key) => key + 1);
  }

  function renderTable() {
    if (loading) {
      return (
        <p className="status-text" role="status">
          Loading HID devices…
        </p>
      );
    }

    if (error !== null) {
      return (
        <div className="diagnostic-block" role="alert">
          <p className="diagnostic-title">Failed to list HID devices</p>
          <p className="diagnostic-detail mono">{error}</p>
        </div>
      );
    }

    if (groups.length === 0) {
      return <p className="status-text">No connected HID devices found.</p>;
    }

    const deviceLabel = groups.length === 1 ? "device" : "devices";
    const interfaceLabel = devices.length === 1 ? "interface" : "interfaces";
    const summary = `${groups.length} ${deviceLabel} (${devices.length} ${interfaceLabel})`;

    return (
      <>
        <p className="summary">{summary}</p>
        <div className="table-wrap">
          <table className="device-table">
            <thead>
              <tr>
                <th>VID:PID / Interface</th>
                <th>Product / Usage</th>
                <th>Manufacturer</th>
                <th>Bus</th>
                <th>Serial present</th>
              </tr>
            </thead>
            {groups.map((group) => (
              <tbody key={group.key} className="device-group">
                <tr className="device-group-row">
                  <td className="mono">{group.key}</td>
                  <td className="device-name">{group.product || "Unknown product"}</td>
                  <td>{group.manufacturer || "—"}</td>
                  <td className="bus">{group.bus}</td>
                  <td>{group.serialPresent ? "Yes" : "No"}</td>
                </tr>
                {group.interfaces.map((iface) => (
                  <tr key={interfaceKey(iface)} className="device-interface-row">
                    <td className="interface-cell mono">
                      Interface {formatInterfaceNumber(iface.interfaceNumber)}
                    </td>
                    <td className="mono">{formatUsage(iface.usagePage, iface.usage)}</td>
                    <td className="muted">—</td>
                    <td className="muted">—</td>
                    <td>{iface.serialPresent ? "Yes" : "No"}</td>
                  </tr>
                ))}
              </tbody>
            ))}
          </table>
        </div>
      </>
    );
  }

  return (
    <section className="pane-content" aria-label="Raw HID diagnostics">
      <header className="pane-header">
        <div className="pane-header-main">
          <h1 className="pane-title">Raw HID</h1>
          <p className="pane-meta">Connected HID interfaces and module load diagnostics</p>
        </div>
        <button type="button" className="btn" onClick={handleRefresh} disabled={loading}>
          {loading ? "Refreshing…" : "Refresh"}
        </button>
      </header>

      {diagnostics.length > 0 ? (
        <div className="diagnostics-section" role="alert">
          <h2 className="section-label">Module diagnostics</h2>
          <ul className="diagnostics-list">
            {diagnostics.map((diag, idx) => (
              <li key={`${diag.path}:${idx}`} className="diagnostic-row">
                <p className="diagnostic-path mono">{diag.path}</p>
                <p className="diagnostic-message">{diag.message}</p>
              </li>
            ))}
          </ul>
        </div>
      ) : null}

      {renderTable()}
    </section>
  );
}
