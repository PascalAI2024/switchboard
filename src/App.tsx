import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { listHidDevices } from "./lib/api";
import type { HidDeviceInfo } from "./lib/types";
import "./App.css";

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

function formatHex16(value: number): string {
  return `0x${value.toString(16).toUpperCase().padStart(4, "0")}`;
}

function formatVidPid(vendorId: number, productId: number): string {
  return `${formatHex16(vendorId)}:${formatHex16(productId)}`;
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

function formatError(err: unknown): string {
  if (err instanceof Error) {
    return err.message;
  }
  if (typeof err === "string") {
    return err;
  }
  return String(err);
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

function App() {
  const [devices, setDevices] = useState<HidDeviceInfo[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const requestIdRef = useRef(0);

  const refresh = useCallback(async () => {
    const requestId = ++requestIdRef.current;
    setLoading(true);
    setError(null);

    try {
      const result = await listHidDevices();
      if (requestId === requestIdRef.current) {
        setDevices(result);
      }
    } catch (err) {
      if (requestId === requestIdRef.current) {
        setError(formatError(err));
      }
    } finally {
      if (requestId === requestIdRef.current) {
        setLoading(false);
      }
    }
  }, []);

  useEffect(() => {
    void refresh();
    return () => {
      requestIdRef.current += 1;
    };
  }, [refresh]);

  const groups = useMemo(() => groupDevices(devices), [devices]);

  function handleRefresh() {
    void refresh();
  }

  function renderBody() {
    if (loading) {
      return <p className="status" role="status">Loading HID devices...</p>;
    }

    if (error !== null) {
      return (
        <div className="status status-error" role="alert">
          <p className="status-title">Failed to list HID devices</p>
          <p className="status-detail">{error}</p>
        </div>
      );
    }

    if (groups.length === 0) {
      return <p className="status">No connected HID devices found.</p>;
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
    <main className="app">
      <header className="header">
        <div>
          <h1>Switchboard</h1>
          <p className="subtitle">Connected HID devices</p>
        </div>
        <button type="button" className="btn" onClick={handleRefresh} disabled={loading}>
          {loading ? "Refreshing..." : "Refresh"}
        </button>
      </header>
      {renderBody()}
    </main>
  );
}

export default App;
