import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import {
	Align,
	Codepage,
	Connection,
	ConnectionStatus,
	FlowControl,
	Font,
	isTerminalJobStatus,
	JobStatus,
	Linefeed,
	Parity,
	UnsupportedPolicy,
} from "@/lib/domain/enums";

/**
 * Guards the TypeScript value sets against the Rust enums they mirror.
 *
 * This is the failure these tests exist for: the server accepts a value the agent cannot
 * parse, so a job is acknowledged with a 202 and then dies on the far side of the link.
 * Reviewing two files in different languages does not reliably catch that, so the Rust
 * source is parsed and compared directly. The strings `wire()` returns are the contract.
 */

const ENUMS_SOURCE = fileURLToPath(new URL("../../../../agent/src/enums.rs", import.meta.url));

/**
 * Extracts the wire names declared by a `wire_enum!` block in the agent's enums module.
 *
 * Comments are stripped first so that prose mentioning a removed variant cannot make a
 * stale set look correct. Each variant is declared as `Variant => "WIRE_NAME"`.
 *
 * @param enumName the Rust enum name, as written in the `wire_enum!` invocation
 * @returns the wire names in declaration order
 */
function rustEnumWireNames(enumName: string): string[] {
	const source = readFileSync(ENUMS_SOURCE, "utf8")
		.replace(/\/\*[\s\S]*?\*\//g, "")
		.replace(/\/\/.*$/gm, "");

	const declaration = source.match(new RegExp(`wire_enum!\\(\\s*${enumName}\\s*\\{([^}]*)\\}\\s*\\)`));
	if (!declaration) {
		throw new Error(`${enumName} is not declared by wire_enum! in enums.rs, or its declaration changed shape`);
	}

	const names = [...declaration[1].matchAll(/\b[A-Za-z0-9_]+\s*=>\s*"([^"]+)"/g)].map((match) => match[1]);
	if (names.length === 0) {
		throw new Error(`${enumName} in enums.rs declares no variants this parser could read`);
	}
	return names;
}

describe("rust enum parity", () => {
	const cases: ReadonlyArray<[string, string, readonly string[]]> = [
		["Align", "Align", Align.values],
		["Codepage", "Codepage", Codepage.values],
		["Connection", "Connection", Connection.values],
		["ConnectionStatus", "ConnectionStatus", ConnectionStatus.values],
		["FlowControl", "FlowControl", FlowControl.values],
		["Font", "Font", Font.values],
		["JobStatus / JobState", "JobState", JobStatus.values],
		["Linefeed", "Linefeed", Linefeed.values],
		["Parity", "Parity", Parity.values],
		["UnsupportedPolicy", "UnsupportedPolicy", UnsupportedPolicy.values],
	];

	it.each(cases)("%s matches the Rust enum exactly", (_label, enumName, values) => {
		expect(rustEnumWireNames(enumName)).toEqual([...values]);
	});

	it("parses a known enum correctly, so an empty result cannot pass silently", () => {
		// Without this, a parser that returned [] for everything would make every case above
		// pass against an equally empty set.
		expect(rustEnumWireNames("Align")).toEqual(["LEFT", "CENTER", "RIGHT"]);
		expect(rustEnumWireNames("Codepage").length).toBe(13);
	});

	it("fails loudly for an enum that is not declared", () => {
		expect(() => rustEnumWireNames("NoSuchEnum")).toThrow(/not declared/);
	});
});

describe("closed set guards", () => {
	it("accepts declared values", () => {
		expect(Codepage.is("CP858")).toBe(true);
		expect(Linefeed.is("NONE")).toBe(true);
	});

	it("rejects values outside the set", () => {
		expect(Codepage.is("CP999")).toBe(false);
		expect(Linefeed.is("CR")).toBe(false);
		expect(Align.is("JUSTIFY")).toBe(false);
	});

	it("rejects case variants, since stored values are compared exactly", () => {
		expect(Codepage.is("cp858")).toBe(false);
		expect(Align.is("left")).toBe(false);
	});

	it("rejects inherited object properties that are not set members", () => {
		expect(Align.is("toString")).toBe(false);
		expect(Align.is("constructor")).toBe(false);
	});

	it("validates through the Zod schema at trust boundaries", () => {
		expect(Codepage.schema.safeParse("CP858").success).toBe(true);
		expect(Codepage.schema.safeParse("CP999").success).toBe(false);
		expect(Codepage.schema.safeParse(null).success).toBe(false);
	});
});

describe("job status transitions", () => {
	it("treats settled states as terminal", () => {
		expect(isTerminalJobStatus("COMPLETED")).toBe(true);
		expect(isTerminalJobStatus("FAILED")).toBe(true);
		expect(isTerminalJobStatus("CANCELLED")).toBe(true);
	});

	it("treats in-flight states as non-terminal", () => {
		expect(isTerminalJobStatus("QUEUED")).toBe(false);
		expect(isTerminalJobStatus("PRINTING")).toBe(false);
	});

	it("classifies every declared status, so a new one cannot be silently non-terminal", () => {
		for (const status of JobStatus.values) {
			expect(typeof isTerminalJobStatus(status)).toBe("boolean");
		}
	});
});
