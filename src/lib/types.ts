export type HidBus = "usb" | "bluetooth" | "i2c" | "spi" | "unknown";

export interface HidDeviceInfo {
  path: string;
  vendorId: number;
  productId: number;
  usagePage: number;
  usage: number;
  interfaceNumber: number;
  releaseNumber: number;
  manufacturer: string | null;
  product: string | null;
  serialPresent: boolean;
  bus: HidBus;
}

export type CapabilityKind = "range" | "enum" | "toggle";

export interface EnumOptionView {
  value: number;
  label: string;
}

export interface CapabilityView {
  id: string;
  label: string;
  kind: CapabilityKind;
  unit: string | null;
  readable: boolean;
  writable: boolean;
  min: number | null;
  max: number | null;
  step: number | null;
  values: EnumOptionView[] | null;
  on: number | null;
  off: number | null;
}

export interface DeviceView {
  key: string;
  name: string;
  vendorId: number;
  productId: number;
  interfaceNumber: number;
  usagePage: number;
  usage: number;
  moduleId: string;
  capabilities: CapabilityView[];
}

export interface WriteResult {
  value: number | null;
}

export interface ModuleDiagnostic {
  path: string;
  message: string;
}

export interface MonitorView {
  id: string;
  name: string;
  manufacturer: string;
  productCode: number;
  primary: boolean;
  ddc: boolean;
}

export interface VcpValue {
  current: number;
  max: number;
}

export interface InputOptionView {
  value: number;
  label: string;
}

export interface MonitorState {
  brightness: VcpValue | null;
  contrast: VcpValue | null;
  input: VcpValue | null;
  inputOptions: InputOptionView[];
}

export interface MonitorSetResult {
  id: string;
  name: string;
  current: number;
  max: number;
}

export interface SkippedMonitor {
  id: string;
  name: string;
  error: string;
}

export interface SetAllMonitorsResult {
  results: MonitorSetResult[];
  skipped: SkippedMonitor[];
}

export interface ResidentStatus {
  installed: boolean;
  running: boolean;
  autostart: boolean;
}

export interface RgbColor {
  r: number;
  g: number;
  b: number;
}

export interface LightingZoneView {
  name: string;
  zoneType: string;
  ledCount: number;
}

export interface LightingControllerView {
  index: number;
  name: string;
  vendor: string;
  deviceType: string;
  ledCount: number;
  zones: LightingZoneView[];
  colors: RgbColor[];
}

export interface LightingStatus {
  running: boolean;
  host: string;
  port: number;
  protocolVersion: number | null;
  controllers: LightingControllerView[];
}
