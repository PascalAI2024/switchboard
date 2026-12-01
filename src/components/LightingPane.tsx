import { useState } from "react";
import { loadLightingProfile, setLightingColor } from "../lib/api";
import { formatError, formatProvenance } from "../lib/capabilities";
import type { ValueProvenance } from "../lib/capabilities";
import {
  formatLightingHeaderMeta,
  normalizeRgbHex,
  summarizeControllerColor,
} from "../lib/lighting";
import type { LightingControllerView } from "../lib/types";

interface LightingPaneProps {
  controller: LightingControllerView;
  profiles: string[];
  refreshing: boolean;
  onControllerUpdated: (updated: LightingControllerView) => void;
  onRefresh: () => void;
}

const DEFAULT_PICKER_HEX = "#FFFFFF";

export function LightingPane({
  controller,
  profiles,
  refreshing,
  onControllerUpdated,
  onRefresh,
}: LightingPaneProps) {
  const [draftHex, setDraftHex] = useState<string | null>(null);
  const [colorProvenance, setColorProvenance] = useState<ValueProvenance>(() =>
    controller.colors.length > 0 ? "device" : "unknown",
  );
  const [applyingColor, setApplyingColor] = useState(false);
  const [colorError, setColorError] = useState<string | null>(null);

  const [selectedProfile, setSelectedProfile] = useState<string>(() => profiles[0] ?? "");
  const [loadedProfile, setLoadedProfile] = useState<string | null>(null);
  const [loadingProfile, setLoadingProfile] = useState(false);
  const [profileError, setProfileError] = useState<string | null>(null);

  const summary = summarizeControllerColor(controller.colors);
  const currentHex = summary.kind === "uniform" ? summary.hex : null;
  const pickerHex = draftHex ?? currentHex ?? DEFAULT_PICKER_HEX;

  const effectiveProfile =
    selectedProfile !== "" && profiles.includes(selectedProfile)
      ? selectedProfile
      : (profiles[0] ?? "");

  function handleColorInputChange(rawValue: string) {
    const normalized = normalizeRgbHex(rawValue);
    if (normalized !== null) {
      setDraftHex(normalized);
    }
  }

  function handleApplyColor() {
    if (applyingColor || controller.ledCount === 0) {
      return;
    }
    const targetHex = pickerHex;
    setApplyingColor(true);
    setColorError(null);

    setLightingColor(controller.index, targetHex)
      .then((updated) => {
        onControllerUpdated(updated);
        setDraftHex(null);
        setColorProvenance("session");
        setColorError(null);
      })
      .catch((err: unknown) => {
        setDraftHex(null);
        setColorError(formatError(err));
      })
      .finally(() => {
        setApplyingColor(false);
      });
  }

  function handleLoadProfile() {
    if (loadingProfile || effectiveProfile === "") {
      return;
    }
    const target = effectiveProfile;
    setLoadingProfile(true);
    setProfileError(null);

    loadLightingProfile(target)
      .then(() => {
        setLoadedProfile(target);
        setProfileError(null);
        setDraftHex(null);
        setColorProvenance("device");
        onRefresh();
      })
      .catch((err: unknown) => {
        setSelectedProfile(loadedProfile ?? profiles[0] ?? "");
        setProfileError(formatError(err));
      })
      .finally(() => {
        setLoadingProfile(false);
      });
  }

  function handleRefreshClick() {
    setDraftHex(null);
    setColorError(null);
    setProfileError(null);
    setColorProvenance(controller.colors.length > 0 ? "device" : "unknown");
    onRefresh();
  }

  const anyBusy = refreshing || applyingColor || loadingProfile;
  const headerMeta = formatLightingHeaderMeta(controller);
  const colorProvenanceText =
    controller.ledCount === 0
      ? "device reports no addressable LEDs"
      : formatProvenance(colorProvenance);

  return (
    <section className="pane-content" aria-label={controller.name}>
      <header className="pane-header">
        <div className="pane-header-main">
          <h1 className="pane-title">{controller.name}</h1>
          <p className="pane-meta mono">{headerMeta}</p>
        </div>
        <button type="button" className="btn" disabled={anyBusy} onClick={handleRefreshClick}>
          {refreshing ? "Reading…" : "Refresh"}
        </button>
      </header>

      <div className="cap-list">
        <div className="cap-row">
          <div className="cap-label">Color</div>
          <div className="cap-body">
            <div className="cap-control-line">
              <div className="control-inline">
                <span className="color-readout">
                  {summary.kind === "uniform" ? (
                    <>
                      <span
                        className="color-swatch"
                        style={{ backgroundColor: summary.hex }}
                        aria-hidden="true"
                      />
                      <span className="mono">{summary.hex}</span>
                    </>
                  ) : summary.kind === "mixed" ? (
                    <span className="unknown-value">mixed</span>
                  ) : (
                    <span className="unknown-value">—</span>
                  )}
                </span>
                <input
                  type="color"
                  className="color-input"
                  aria-label="Color"
                  value={pickerHex.toLowerCase()}
                  disabled={applyingColor || controller.ledCount === 0}
                  onChange={(event) => handleColorInputChange(event.currentTarget.value)}
                />
                <button
                  type="button"
                  className="btn"
                  disabled={applyingColor || controller.ledCount === 0}
                  onClick={handleApplyColor}
                >
                  Apply
                </button>
              </div>
              <span
                className={applyingColor ? "spinner spinner-visible" : "spinner"}
                role={applyingColor ? "status" : undefined}
                aria-label={applyingColor ? "Applying color" : undefined}
                aria-hidden={!applyingColor}
              />
            </div>
            <p className="provenance">{colorProvenanceText}</p>
            {colorError !== null ? (
              <p className="cap-error" role="alert">
                {colorError}
              </p>
            ) : null}
          </div>
        </div>

        {profiles.length > 0 ? (
          <div className="cap-row">
            <div className="cap-label">Profiles</div>
            <div className="cap-body">
              <div className="cap-control-line">
                <div className="control-inline">
                  <select
                    className="select"
                    aria-label="Profile"
                    value={effectiveProfile}
                    disabled={loadingProfile}
                    onChange={(event) => setSelectedProfile(event.currentTarget.value)}
                  >
                    {profiles.map((name) => (
                      <option key={name} value={name}>
                        {name}
                      </option>
                    ))}
                  </select>
                  <button
                    type="button"
                    className="btn"
                    disabled={loadingProfile || effectiveProfile === ""}
                    onClick={handleLoadProfile}
                  >
                    Load
                  </button>
                </div>
                <span
                  className={loadingProfile ? "spinner spinner-visible" : "spinner"}
                  role={loadingProfile ? "status" : undefined}
                  aria-label={loadingProfile ? "Loading profile" : undefined}
                  aria-hidden={!loadingProfile}
                />
              </div>
              <p className="provenance">
                {loadedProfile !== null
                  ? `set by Switchboard (${loadedProfile})`
                  : "saved in OpenRGB"}
              </p>
              {profileError !== null ? (
                <p className="cap-error" role="alert">
                  {profileError}
                </p>
              ) : null}
            </div>
          </div>
        ) : null}
      </div>
    </section>
  );
}
