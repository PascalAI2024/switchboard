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
