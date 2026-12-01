import { useCallback, useEffect, useState } from "react";
import { readCapability, writeCapability } from "../lib/api";
import { formatError, formatHex16, formatVidPid } from "../lib/capabilities";
import type { CapabilityView, DeviceView } from "../lib/types";
import { CapabilityRow } from "./CapabilityRow";
import type { CapabilityState } from "./CapabilityRow";

interface DevicePaneProps {
  device: DeviceView;
}

function initialCapabilityStates(capabilities: CapabilityView[]): Record<string, CapabilityState> {
  const states: Record<string, CapabilityState> = {};
  for (const cap of capabilities) {
    states[cap.id] = {
      value: null,
      provenance: cap.readable ? "loading" : "unknown",
      writing: false,
      error: null,
      revision: 0,
    };
  }
  return states;
}

function formatInterfaceDetail(device: DeviceView): string {
  if (device.interfaceNumber >= 0) {
    return `interface ${device.interfaceNumber}`;
  }
  return `usage ${formatHex16(device.usagePage)}:${formatHex16(device.usage)}`;
}

export function DevicePane({ device }: DevicePaneProps) {
  const [capStates, setCapStates] = useState<Record<string, CapabilityState>>(() =>
    initialCapabilityStates(device.capabilities),
  );
  const [readCycle, setReadCycle] = useState(0);

  useEffect(() => {
    let cancelled = false;

    for (const cap of device.capabilities) {
      if (!cap.readable) {
        continue;
      }

      readCapability(device.key, cap.id)
        .then((value) => {
          if (cancelled) {
            return;
          }
          setCapStates((prev) => {
            const current = prev[cap.id];
            if (!current) {
              return prev;
            }
            return {
              ...prev,
              [cap.id]: {
                value,
                provenance: value === null ? "unknown" : "device",
                writing: false,
                error: null,
                revision: current.revision + 1,
              },
            };
          });
        })
        .catch((err: unknown) => {
          if (cancelled) {
            return;
          }
          const message = formatError(err);
          setCapStates((prev) => {
            const current = prev[cap.id];
            if (!current) {
              return prev;
            }
            return {
              ...prev,
              [cap.id]: {
                ...current,
                provenance: current.value === null ? "unknown" : current.provenance,
                writing: false,
                error: message,
                revision: current.revision + 1,
              },
            };
          });
        });
    }

    return () => {
      cancelled = true;
    };
  }, [device, readCycle]);

  const handleWrite = useCallback(
    (capabilityId: string, nextValue: number) => {
      setCapStates((prev) => {
        const current = prev[capabilityId];
        if (!current) {
          return prev;
        }
        return {
          ...prev,
          [capabilityId]: {
            ...current,
            writing: true,
          },
        };
      });

      writeCapability(device.key, capabilityId, nextValue)
        .then((result) => {
          const confirmed = result.value ?? nextValue;
          setCapStates((prev) => {
            const current = prev[capabilityId];
            if (!current) {
              return prev;
            }
            return {
              ...prev,
              [capabilityId]: {
                value: confirmed,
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
          setCapStates((prev) => {
            const current = prev[capabilityId];
            if (!current) {
              return prev;
            }
            return {
              ...prev,
              [capabilityId]: {
                ...current,
                writing: false,
                error: message,
                revision: current.revision + 1,
              },
            };
          });
        });
    },
    [device.key],
  );

  const anyReading = Object.values(capStates).some((entry) => entry.provenance === "loading");
  const anyWriting = Object.values(capStates).some((entry) => entry.writing);
  const vidPid = formatVidPid(device.vendorId, device.productId);
  const deviceMeta = `${vidPid} · ${formatInterfaceDetail(device)} · ${device.moduleId}`;

  return (
    <section className="pane-content" aria-label={device.name}>
      <header className="pane-header">
        <div className="pane-header-main">
          <h1 className="pane-title">{device.name}</h1>
          <p className="pane-meta mono">{deviceMeta}</p>
        </div>
        <button
          type="button"
          className="btn"
          disabled={anyReading || anyWriting}
          onClick={() => {
            setCapStates(initialCapabilityStates(device.capabilities));
            setReadCycle((count) => count + 1);
          }}
        >
          {anyReading ? "Reading…" : "Refresh"}
        </button>
      </header>

      <div className="cap-list">
        {device.capabilities.map((capability) => {
          const state = capStates[capability.id] ?? {
            value: null,
            provenance: capability.readable ? "loading" : "unknown",
            writing: false,
            error: null,
            revision: 0,
          };
          return (
            <CapabilityRow
              key={capability.id}
              capability={capability}
              state={state}
              onWrite={handleWrite}
            />
          );
        })}
      </div>
    </section>
  );
}
