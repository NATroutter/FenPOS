import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { IMAGE_LIMITS, JOB_LIMITS, MAX_FRAME_BYTES, MAX_OUTSTANDING_JOBS, WIRE_LIMITS } from "@/lib/link/protocol";
import { BARCODE_HEIGHT_DOTS, LINE_PITCH_DOTS } from "@/lib/markup/blocks";

/**
 * The agent restates every bound on this protocol, because a receiver that trusts the sender's
 * range checks has not validated anything. Restating them means they can drift, and drift here
 * is not a failed build: it is a job this server accepts and the agent then refuses, or worse,
 * one the agent accepts and should not have.
 *
 * This is a monorepo, so the Rust file is right there to read. Reading it is cruder than
 * generating both sides from one description, and much cheaper: the numbers are few, they change
 * rarely, and a mismatch here names exactly which one moved.
 *
 * **Every expectation comes from the schema module, never from a number typed in here.** A row
 * comparing the agent's constant against a literal restated in this file catches the agent moving
 * and nothing else — and the direction it misses is the worse one, because a bound loosened on
 * this side produces a job the API accepts and the agent then drops.
 *
 * What this table cannot see is drift in meaning behind a number that hasn't moved. The frame cap
 * is the example worth naming: both sides must measure it in UTF-8 bytes rather than characters,
 * and this table would not notice if one side started counting characters while the declared
 * number stayed where it is. Each side asserts that property in its own suite instead.
 */
const CODEC = fileURLToPath(new URL("../../../../agent/src/link/codec.rs", import.meta.url));

/** The module the codec takes its raster dimension bounds from, written `model::NAME` there. */
const MODEL = fileURLToPath(new URL("../../../../agent/src/markup/model.rs", import.meta.url));

/**
 * Reads `const NAME: <integer type> = ...;` from the agent's codec, public or private, or from the
 * markup model when the codec's own declaration is a path such as `model::MAX_WIDTH_DOTS`. The
 * right-hand side is a literal (underscores allowed), a multiplication of literals, or a
 * subtraction naming another constant declared the same way, which covers every shape a bound takes
 * there, including one derived from another bound.
 */
function agentBound(name: string, file: string = CODEC): number {
	const source = readFileSync(file, "utf8")
		.replace(/\/\*[\s\S]*?\*\//g, "")
		.replace(/\/\/.*$/gm, "");
	const declaration = source.match(new RegExp(`const ${name}: (?:usize|u8|u16|u32|i32|u64)\\s*=\\s*([^;]+);`));
	if (!declaration) {
		throw new Error(`${name} is not declared in ${file}, or its declaration changed shape`);
	}
	return resolveExpression(declaration[1].trim(), file);
}

function resolveExpression(expression: string, file: string): number {
	const operands = expression.split(/\s*([-*])\s*/);
	if (operands.length === 1) {
		return resolveOperand(expression, file);
	}
	let value = resolveOperand(operands[0].trim(), file);
	for (let index = 1; index < operands.length; index += 2) {
		const operator = operands[index];
		const operand = resolveOperand(operands[index + 1].trim(), file);
		value = operator === "-" ? value - operand : value * operand;
	}
	return value;
}

function resolveOperand(token: string, file: string): number {
	if (/^[0-9_]+$/.test(token)) {
		return Number(token.replace(/_/g, ""));
	}
	const qualified = token.match(/^model::(\w+)$/);
	if (qualified) {
		return agentBound(qualified[1], MODEL);
	}
	return agentBound(token, file);
}

describe("the agent's bounds match this protocol", () => {
	it.each([
		["MAX_FRAME_BYTES", MAX_FRAME_BYTES],
		["MAX_LINES", JOB_LIMITS.maxLines],
		["MAX_SPANS_PER_LINE", JOB_LIMITS.maxSpansPerLine],
		["MAX_SPAN_CHARS", JOB_LIMITS.maxSpanChars],
		["MAX_DIRECTIVES_PER_LINE", JOB_LIMITS.maxDirectivesPerLine],
		["MAX_RASTER_CHARS", IMAGE_LIMITS.maxRasterChars],
		["MAX_SYNCED_RASTERS", IMAGE_LIMITS.maxSyncedRasters],
		["MAX_RASTER_WIDTH_DOTS", IMAGE_LIMITS.maxWidthDots],
		["MAX_RASTER_HEIGHT_DOTS", IMAGE_LIMITS.maxHeightDots],
		["MAX_DEVICES", WIRE_LIMITS.maxDevices],
		["MAX_RAW_CHARS", WIRE_LIMITS.maxRawChars],
		["MAX_ID_CHARS", WIRE_LIMITS.maxIdChars],
		["MAX_PORT_CHARS", WIRE_LIMITS.maxPortChars],
		["MAX_AGENT_NAME_CHARS", WIRE_LIMITS.maxAgentNameChars],
		["MAX_QR_CHARS", WIRE_LIMITS.maxQrChars],
		["MAX_PDF417_CHARS", WIRE_LIMITS.maxPdf417Chars],
		["MAX_BARCODE_CHARS", WIRE_LIMITS.maxBarcodeChars],
		["MAX_CODE128_CHARS", WIRE_LIMITS.maxBarcodeChars - WIRE_LIMITS.code128SelectorChars],
		["MAX_REPORTED_OUTSTANDING", MAX_OUTSTANDING_JOBS],
		["MAX_FEED_DOTS", WIRE_LIMITS.maxFeedDots],
	])("%s", (name, expected) => {
		expect(agentBound(name)).toBe(expected);
	});
});

/** The agent's ESC/POS renderer, which sets the line pitch and feeds blocks on to whole lines. */
const ESCPOS = fileURLToPath(new URL("../../../../agent/src/encoding/escpos.rs", import.meta.url));

/**
 * The line pitch is not a bound on the wire, but it is a contract across it all the same: this
 * server charges and previews a block by whole lines of `LINE_PITCH_DOTS`, and the agent feeds the
 * paper by its own figure. If the two differ, every raster's preview is wrong by the difference.
 */
describe("the agent's line pitch matches this server's", () => {
	it("LINE_PITCH_DOTS", () => {
		expect(agentBound("LINE_PITCH_DOTS", ESCPOS)).toBe(LINE_PITCH_DOTS);
	});

	/** The agent feeds a barcode on from the height it set, and this server charges the same height. */
	it("BARCODE_HEIGHT_DOTS", () => {
		expect(agentBound("BARCODE_HEIGHT_DOTS", ESCPOS)).toBe(BARCODE_HEIGHT_DOTS);
	});
});
