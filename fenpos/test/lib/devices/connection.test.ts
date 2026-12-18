import { describe, expect, it } from "vitest";
import { applyScannedPort, CONNECTION_LABELS, usesSerialSettings } from "@/lib/devices/connection";
import { Connection } from "@/lib/domain/enums";
import type { SerialPortInfo } from "@/lib/link/protocol";

const values = {
	name: "kitchen",
	port: "",
	connection: "SERIAL" as const,
	baudRate: 19200,
	parity: "NONE" as const,
};

function scanned(name: string, connection: SerialPortInfo["connection"]): SerialPortInfo {
	return { name, description: "printer", vendorId: 0, productId: 0, serialNumber: "", connection };
}

describe("device connection helpers", () => {
	it("labels every connection type", () => {
		expect(Object.keys(CONNECTION_LABELS).sort()).toEqual([...Connection.values].sort());
	});

	it("only serial printers use serial settings", () => {
		expect(usesSerialSettings("SERIAL")).toBe(true);
		expect(usesSerialSettings("USB_PRINTER")).toBe(false);
	});

	it("picking a scanned USB printer switches the connection and keeps the serial values", () => {
		const result = applyScannedPort(values, scanned("usb/lp0", "USB_PRINTER"));
		expect(result.port).toBe("usb/lp0");
		expect(result.connection).toBe("USB_PRINTER");
		expect(result.baudRate).toBe(19200);
		expect(result.name).toBe("kitchen");
	});

	it("picking a serial port switches back to serial", () => {
		const usb = { ...values, port: "usb/lp0", connection: "USB_PRINTER" as const };
		const result = applyScannedPort(usb, scanned("COM3", "SERIAL"));
		expect(result.port).toBe("COM3");
		expect(result.connection).toBe("SERIAL");
	});
});
