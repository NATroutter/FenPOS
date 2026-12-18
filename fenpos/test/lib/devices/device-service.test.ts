import { beforeEach, describe, expect, it } from "vitest";
import { prisma } from "@/lib/db";
import { createDevice, DEVICE_DEFAULTS, type DeviceInput, updateDevice } from "@/lib/devices/device-service";
import { ApiError } from "@/lib/errors";

/** Tests for how the device service stores a printer's connection type. */

beforeEach(async () => {
	await prisma.webhookDelivery.deleteMany();
	await prisma.webhook.deleteMany();
	await prisma.job.deleteMany();
	await prisma.apiKey.deleteMany();
	await prisma.device.deleteMany();
	await prisma.agent.deleteMany();
	await prisma.setting.deleteMany();
});

function usbInput(overrides: Partial<DeviceInput> = {}): DeviceInput {
	return { ...DEVICE_DEFAULTS, name: "lp", port: "usb/lp0", connection: "USB_PRINTER", ...overrides };
}

describe("device connection type", () => {
	it("stores the connection type a printer is created with", async () => {
		const agent = await prisma.agent.create({ data: { name: "a1" } });
		const id = await createDevice(agent.id, usbInput());

		const row = await prisma.device.findUniqueOrThrow({ where: { id } });
		expect(row.connection).toBe("USB_PRINTER");
	});

	it("keeps the serial settings when a printer switches to USB and back", async () => {
		const agent = await prisma.agent.create({ data: { name: "a1" } });
		const serial = usbInput({ connection: "SERIAL", port: "COM3", baudRate: 19200, parity: "EVEN" });
		const id = await createDevice(agent.id, serial);

		await updateDevice(id, { ...serial, connection: "USB_PRINTER" });
		let row = await prisma.device.findUniqueOrThrow({ where: { id } });
		expect(row.connection).toBe("USB_PRINTER");
		expect(row.baudRate).toBe(19200);
		expect(row.parity).toBe("EVEN");

		await updateDevice(id, { ...serial, connection: "SERIAL" });
		row = await prisma.device.findUniqueOrThrow({ where: { id } });
		expect(row.connection).toBe("SERIAL");
		expect(row.baudRate).toBe(19200);
		expect(row.parity).toBe("EVEN");
	});

	it("refuses an unknown connection type", async () => {
		const agent = await prisma.agent.create({ data: { name: "a1" } });
		await expect(createDevice(agent.id, usbInput({ connection: "NETWORK" as never }))).rejects.toBeInstanceOf(ApiError);
	});

	it("a row stored without a connection is serial", async () => {
		const agent = await prisma.agent.create({ data: { name: "a1" } });
		const row = await prisma.device.create({ data: { agentId: agent.id, name: "bar", port: "COM3" } });
		expect(row.connection).toBe("SERIAL");
	});
});
