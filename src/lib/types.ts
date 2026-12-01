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
