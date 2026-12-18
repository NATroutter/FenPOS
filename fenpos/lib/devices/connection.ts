import type { Connection } from "@/lib/domain/enums";
import type { SerialPortInfo } from "@/lib/link/protocol";

/** How each way of reaching a printer is named in the panel. */
export const CONNECTION_LABELS: Record<Connection, string> = {
	SERIAL: "Serial",
	USB_PRINTER: "USB printer",
};

/** Whether baud rate, parity and the other line settings mean anything for this kind of connection. */
export function usesSerialSettings(connection: Connection): boolean {
	return connection === "SERIAL";
}

/**
 * Applies a port the agent listed. The port decides the connection type, because a name such as
 * `usb/lp0` only means something to the code that opens it. Every other value stays as it was, so
 * switching back to a serial port finds the operator's serial settings intact.
 */
export function applyScannedPort<T extends { port: string; connection: Connection }>(
	values: T,
	port: SerialPortInfo,
): T {
	return { ...values, port: port.name, connection: port.connection };
}
