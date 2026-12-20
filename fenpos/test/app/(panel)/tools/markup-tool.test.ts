import { readFileSync } from "node:fs";
import { describe, expect, it, vi } from "vitest";
import { bundledLogoRaster } from "@/lib/assets/bundled-logo";
import { rasterToPngDataUrl } from "@/lib/assets/preview";
import { prisma } from "@/lib/db";
import { tagByName } from "@/lib/markup/tags";

// The session guard redirects, and a redirect is not what this file is about. Everything
// downstream of it is the real pipeline against the real database.
vi.mock("@/lib/auth/require-session", () => ({
	requireSession: async () => ({
		id: "test-user",
		name: "Test User",
		email: "test@example.com",
		isSuperuser: true,
		mustChangePassword: false,
	}),
	currentUser: async () => ({
		id: "test-user",
		name: "Test User",
		email: "test@example.com",
		isSuperuser: true,
		mustChangePassword: false,
	}),
}));

const { preview } = await import("@/app/(panel)/tools/actions");

/**
 * The one invariant the "Device test page" example carries: it must say what `test_page.rs` says.
 *
 * The example exists so an operator can hold this editor's preview against the page the agent
 * actually prints and have the difference mean something. The moment the two drift, the comparison
 * is worthless and — worse — silently worthless, because both still render.
 *
 * **What this checks and what it cannot.** Every string literal `test_page.rs` writes into its
 * `data` lines, split around the values it interpolates, and the payloads it interpolates, must
 * appear in this example. That catches the
 * realistic drift, which is a change made to the Rust page and forgotten here: a retitled block, a
 * different QR payload, a tag added or renamed. It is a text comparison across two languages, not
 * an execution of either, so it cannot catch everything: a line *removed* from the Rust page
 * leaves nothing behind to look for, and the parts the two sides compute rather than quote (the
 * ruler, the device's own name, the codepage sample) are outside it by construction. Those are
 * covered on the agent side by its `test_page` tests and are documented here as the gap they are.
 */

/** `test_page.rs`, which is the source of truth for what the page contains. */
const TEST_PAGE = readFileSync("../agent/src/print/test_page.rs", "utf8");

/** `bundled.rs`, which owns the name of the image the page prints. */
const BUNDLED_IMAGES = readFileSync("../agent/src/print/bundled.rs", "utf8");

/** This file's own source, since `EXAMPLES` is private to the module. */
const MARKUP_TOOL = readFileSync("app/(panel)/tools/markup-tool.tsx", "utf8");

/**
 * Just the `EXAMPLES` array, for the checks that go looking for examples by label.
 *
 * Narrowed to the array rather than scanning the whole file, because `label:` is an ordinary field
 * name — the toolbar's tag menus use it too. Scanning the module picked those up as examples and
 * then sliced a real example's source short at the first menu entry. Anything reading a module-level
 * constant still reads {@link MARKUP_TOOL}; only the label scan is scoped.
 */
const EXAMPLES_SOURCE = (() => {
	const from = MARKUP_TOOL.indexOf("const EXAMPLES: Example[] = [");
	const to = MARKUP_TOOL.indexOf("\n];", from);
	expect(from, "the EXAMPLES array has been renamed or removed").toBeGreaterThan(-1);
	expect(to).toBeGreaterThan(from);
	return MARKUP_TOOL.slice(from, to);
})();

/**
 * The example's own text, cut out of the module.
 *
 * Sliced rather than searched whole: `<hr>` and `<cut>` appear in every example here, so a check
 * against the file would pass on lines belonging to some other one.
 */
const EXAMPLE = (() => {
	const from = EXAMPLES_SOURCE.indexOf('label: "Device test page"');
	const to = EXAMPLES_SOURCE.indexOf('label: "Wrapping"');
	expect(from, "the Device test page example has been renamed or removed").toBeGreaterThan(-1);
	expect(to).toBeGreaterThan(from);
	return EXAMPLES_SOURCE.slice(from, to);
})();

/**
 * Every fixed piece of text `test_page.rs` writes into the page.
 *
 * Read from `body_for` only, up to the point it serialises the lines. A literal that interpolates a
 * value (`{QR_CONTENT}`, `{}`) is cut at each placeholder, so what is compared is the text around
 * the value rather than the placeholder itself.
 */
function elementLiterals(): string[] {
	const from = TEST_PAGE.indexOf("pub fn body_for(");
	const to = TEST_PAGE.indexOf("let data =", from);
	expect(from, "body_for is no longer declared in test_page.rs").toBeGreaterThan(-1);
	expect(to, "body_for no longer ends by serialising its lines").toBeGreaterThan(from);

	const found: string[] = [];
	for (const [, literal] of TEST_PAGE.slice(from, to).matchAll(/"((?:[^"\\]|\\.)*)"/g)) {
		for (const piece of literal.split(/\{[^}]*\}/)) {
			if (piece.length > 0) {
				found.push(piece);
			}
		}
	}
	return found;
}

/** The value of a `const NAME: &str = "…";` in a Rust source. */
function rustConstant(source: string, name: string): string {
	const match = source.match(new RegExp(`const ${name}: &str\\s*=\\s*"([^"]*)";`));
	expect(match, `${name} is not a plain string constant any more`).not.toBeNull();
	return (match as RegExpMatchArray)[1];
}

/** The value of a `const … = "…"` in this package's TypeScript. */
function tsConstant(name: string): string {
	const match = MARKUP_TOOL.match(new RegExp(`const ${name} = "([^"]*)"`));
	expect(match, `${name} is not a plain string constant any more`).not.toBeNull();
	return (match as RegExpMatchArray)[1];
}

/**
 * The value of a `const … = \`…\`` template literal in this package's TypeScript.
 *
 * Separate from {@link tsConstant} because a template literal spans lines — `SAMPLE` is a whole
 * receipt — and a regex anchored to a single line would stop at the first newline inside it.
 */
function tsTemplateConstant(name: string): string {
	const match = MARKUP_TOOL.match(new RegExp(`const ${name} = \`([\\s\\S]*?)\`;`));
	expect(match, `${name} is not a plain template literal any more`).not.toBeNull();
	return (match as RegExpMatchArray)[1];
}

/**
 * `ruler`, copied from the module because it is private to it.
 *
 * A copy is acceptable here for the same reason the text comparisons above are: what this file
 * checks is the example, and the ruler is one of the parts `test_page.rs` and this both *compute*
 * rather than quote, and so already outside the comparison by construction, and covered on the agent side
 * by its `test_page` tests.
 */
function ruler(columns: number): string {
	let out = "";
	for (let column = 1; column <= columns; column++) {
		out += column % 10 === 0 ? String(Math.floor(column / 10) % 10) : column % 5 === 0 ? "+" : ".";
	}
	return out;
}

/**
 * The grid examples' top and bottom cell pad, copied from the module for the same reason
 * {@link ruler} is: the module is read as text here, so its helpers are evaluated by a copy.
 */
function squareCellPad(columns: number, across: number, inset: number): number {
	const cellWidth = (columns * 12 - 2 * inset) / across;
	return Math.max(0, Math.round((cellWidth - 24 - 1) / 2));
}

/** A PNG data URI's pixel size, read from its header. */
function pngSize(dataUrl: string): { width: number; height: number } {
	const bytes = Buffer.from(dataUrl.slice(dataUrl.indexOf(",") + 1), "base64");
	return { width: bytes.readUInt32BE(16), height: bytes.readUInt32BE(20) };
}

/**
 * The example's elements, read out of the module's source and evaluated for a device.
 *
 * The module is a client component and importing it into a Node test would drag in the editor; the
 * elements themselves are one string literal or template per line, so they can be read directly.
 * Anything this cannot evaluate is thrown on rather than skipped — an element quietly dropped here
 * would be an element the preview below never exercises.
 *
 * @param device the values the example interpolates
 * @param source the example's own source, defaulting to the Device test page for the tests below
 *   that were written before any other example needed this
 * @returns one element per line, exactly as the Examples menu would insert them
 */
function exampleElements(
	device: { deviceName: string; columns: number; codepage: string },
	source: string = EXAMPLE,
): string[] {
	const open = source.indexOf("[");
	const close = source.indexOf('].join("\\n")');
	expect(open, "the example is not an array literal any more").toBeGreaterThan(-1);
	expect(close).toBeGreaterThan(open);

	return source
		.slice(open + 1, close)
		.split("\n")
		.map((line) => line.trim().replace(/,$/, ""))
		.filter((line) => line.length > 0)
		.map((entry) => {
			if (entry === "ruler(device.columns)") {
				return ruler(device.columns);
			}
			if (entry === "CODEPAGE_SAMPLE") {
				return tsConstant("CODEPAGE_SAMPLE");
			}
			const quoted = /^(["`])([\s\S]*)\1$/.exec(entry);
			expect(quoted, `the example writes an element this test cannot evaluate: ${entry}`).not.toBeNull();
			return (quoted as RegExpExecArray)[2]
				.replaceAll("${device.deviceName}", device.deviceName)
				.replaceAll("${device.columns}", String(device.columns))
				.replace(/\$\{squareCellPad\(device\.columns, (\d+), (\d+)\)\}/g, (_, across: string, inset: string) =>
					String(squareCellPad(device.columns, Number(across), Number(inset))),
				)
				.replaceAll("${device.codepage}", device.codepage)
				.replaceAll("${BUNDLED_LOGO}", tsConstant("BUNDLED_LOGO"));
		});
}

/** Every label the Examples menu offers, read out in the order the module defines them. */
function exampleLabels(): string[] {
	return [...EXAMPLES_SOURCE.matchAll(/label: "([^"]*)"/g)].map((match) => match[1]);
}

/**
 * Just the `RIBBON_TABS` array of the toolbar, for the checks that go looking for its buttons.
 *
 * Read as text for the same reason the module above is: what is checked is what the toolbar offers,
 * not whether a client component can be mounted here.
 */
const RIBBON_SOURCE = (() => {
	const source = readFileSync("app/(panel)/tools/markup-ribbon.tsx", "utf8");
	const from = source.indexOf("export const RIBBON_TABS: RibbonTab[] = [");
	const to = source.indexOf("\n];", from);
	expect(from, "the RIBBON_TABS array has been renamed or removed").toBeGreaterThan(-1);
	expect(to).toBeGreaterThan(from);
	return source.slice(from, to);
})();

/** Every button the toolbar offers, as its label, its tag and what it asks for first. */
function ribbonActions(): { label: string; tag: string; prompt?: string }[] {
	return [
		...RIBBON_SOURCE.matchAll(
			/label: "([^"]*)",\s*tag: "([^"]*)"(?:,\s*(?:attributes: \{[^}]*\},\s*)?prompt: "([^"]*)")?/g,
		),
	].map((match) => ({ label: match[1], tag: match[2], prompt: match[3] }));
}

/**
 * One example's own source, from its label up to the next one's (or the end of the file for the
 * last example).
 *
 * Slicing rather than parsing the object literal, for the same reason {@link EXAMPLE} above does:
 * this is a text comparison against the module's source, not an evaluation of it.
 */
function exampleSource(label: string): string {
	const labels = exampleLabels();
	const index = labels.indexOf(label);
	expect(index, `no example is labelled ${JSON.stringify(label)}`).toBeGreaterThanOrEqual(0);

	const from = EXAMPLES_SOURCE.indexOf(`label: "${label}"`);
	const to =
		index + 1 < labels.length ? EXAMPLES_SOURCE.indexOf(`label: "${labels[index + 1]}"`) : EXAMPLES_SOURCE.length;
	return EXAMPLES_SOURCE.slice(from, to);
}

/**
 * The markup one example would load into the editor, built the same way the Examples menu builds
 * it for the given device.
 *
 * Two shapes exist among the examples. Most build an array of lines and join them, which
 * {@link exampleElements} already evaluates for the Device test page; "Café receipt" instead
 * returns {@link SAMPLE} — a template literal constant — directly, so that shape is read out on
 * its own rather than forced through the array parser.
 */
function exampleMarkup(label: string, device: { deviceName: string; columns: number; codepage: string }): string {
	const source = exampleSource(label);
	if (source.includes("build: () => SAMPLE")) {
		return tsTemplateConstant("SAMPLE");
	}
	return exampleElements(device, source).join("\n");
}

describe("the Device test page example", () => {
	it("writes every line test_page.rs writes", () => {
		const literals = elementLiterals();

		// A backslash would mean the literals need unescaping before they can be compared, which
		// this deliberately does not do — it would rather fail loudly than compare the wrong text.
		expect(literals.every((literal) => !literal.includes("\\"))).toBe(true);
		expect(literals.length).toBeGreaterThan(10);

		for (const literal of literals) {
			expect(EXAMPLE, `test_page.rs writes ${JSON.stringify(literal)} and this example does not`).toContain(literal);
		}
	});

	it("carries the same symbol payloads", () => {
		for (const name of ["QR_CONTENT", "BARCODE_CONTENT", "PDF417_CONTENT"]) {
			expect(EXAMPLE, `${name} has drifted`).toContain(rustConstant(TEST_PAGE, name));
		}
	});

	/**
	 * The bug this example used to carry: loading it and pressing Preview reported
	 * `line 23  unknown_asset  There is no image called 'fenpos'.`
	 *
	 * The panel could not reach the rasters bundled in the agent's binary, so the one example that
	 * exists to be compared against real paper could not be rendered at all. It now resolves the
	 * reserved name from `public/fenpos-logo.png` through the same ditherer, and this drives the
	 * very server action the button calls, over the example's own elements.
	 */
	it("previews on a 42-column printer with the logo drawn, not reported missing", async () => {
		const agent = await prisma.agent.create({ data: { name: `example-${process.pid}` } });
		const device = await prisma.device.create({
			data: { agentId: agent.id, name: "example-counter", port: "COM9", columns: 42 },
		});

		const elements = exampleElements({
			deviceName: device.name,
			columns: device.columns,
			codepage: device.codepage,
		});
		// The element the failure named. Stated rather than searched for, so that the example
		// growing a line above it is something this notices instead of quietly following.
		expect(elements[22]).toBe("<align to=center><image>fenpos</image></align>");

		const result = await preview(device.id, elements.join("\n"));

		expect(result.errors).toEqual([]);
		const images = (result.lines ?? []).flatMap((line) => line.blocks).filter((block) => block.kind === "IMAGE");
		expect(images).toHaveLength(1);
		expect(images[0].ref).toBe("fenpos");
		// The dots drawn are the dots the agent has bundled for 42 columns, which is what makes the
		// preview worth holding against the paper. `bundled-logo.test.ts` is what pins those to the
		// committed `.raster`; this checks the preview shows them rather than a rescale.
		expect(images[0].png).toBe(await rasterToPngDataUrl(await bundledLogoRaster(504)));
		expect(images[0].widthFraction).toBe(1);
	});

	it("names the image the agent bundles", () => {
		// The name is a constant on both sides, `bundled::NAME` there and `BUNDLED_LOGO`
		// here, so it is not among the literals above and has to be matched through its
		// declaration. The example is checked separately for actually using it.
		expect(MARKUP_TOOL).toContain(`const BUNDLED_LOGO = "${rustConstant(BUNDLED_IMAGES, "NAME")}"`);
		expect(EXAMPLE).toMatch(/<image>\$\{BUNDLED_LOGO\}<\/image>/);
	});
});

describe("the toolbar ribbon", () => {
	it("offers every element the toolbar used to, somewhere on one of its tabs", () => {
		const labels = ribbonActions().map((action) => action.label);

		for (const label of [
			"Bold",
			"Underline",
			"Invert",
			"Font",
			"Wide",
			"Tall",
			"Double",
			"Triple",
			"Wrap",
			"No wrap",
			"Left",
			"Centre",
			"Right",
			"Box",
			"Table",
			"Rule",
			"Fill",
			"List",
			"Checkbox",
			"Image",
			"Chart",
			"Gauge",
			"Variable",
			"QR code",
			"Barcode",
			"PDF417",
			"Feed",
			"Cut",
			"Cash drawer",
		]) {
			expect(labels, `"${label}" is missing from the toolbar`).toContain(label);
		}
	});

	it("writes only tags the language has, and asks only through dialogs that exist", () => {
		const dialog = readFileSync("app/(panel)/tools/insert-dialog.tsx", "utf8");
		const actions = ribbonActions();
		expect(actions.length).toBeGreaterThan(20);

		for (const { label, tag, prompt } of actions) {
			if (tag !== "variable") {
				expect(tagByName(tag), `"${label}" writes <${tag}>, which is not a tag`).toBeDefined();
			}
			if (prompt !== undefined) {
				expect(dialog, `"${label}" asks through "${prompt}", which the insert dialog has no prompt for`).toMatch(
					new RegExp(`\\n\\t${prompt}: \\{\\s*title:`),
				);
			}
		}
	});

	it("no longer offers the two fixed font buttons, since a font now takes a dialog", () => {
		expect(MARKUP_TOOL).not.toContain('label: "Font A"');
		expect(MARKUP_TOOL).not.toContain('label: "Font B"');
	});
});

describe("every example", () => {
	/**
	 * Labels this suite cannot exercise, and why — named explicitly rather than skipped silently,
	 * so a reader can tell "excluded on purpose" from "the loop below forgot about it".
	 *
	 * Empty today: every example the menu currently offers evaluates through {@link exampleMarkup}
	 * and compiles against the fixture below. If a future example needs an asset this harness has
	 * no route to, or a device shape the fixture below cannot provide, name it here rather than
	 * letting it fall out of coverage unnoticed.
	 */
	const EXCLUDED: Record<string, string> = {};

	it("compiles every example the menu offers, except what is excluded above", async () => {
		const agent = await prisma.agent.create({ data: { name: `every-example-${process.pid}` } });
		const device = await prisma.device.create({
			data: { agentId: agent.id, name: "every-example", port: "COM11", columns: 42 },
		});

		const labels = exampleLabels();
		expect(labels.length, "the Examples menu is empty").toBeGreaterThan(0);

		for (const label of labels) {
			if (label in EXCLUDED) {
				continue;
			}

			const markup = exampleMarkup(label, {
				deviceName: device.name,
				columns: device.columns,
				codepage: device.codepage,
			});
			const result = await preview(device.id, markup);

			expect(result.errors, `"${label}" failed to compile: ${JSON.stringify(result.errors)}`).toEqual([]);
		}
	});
});

describe("the grid examples", () => {
	it("copies the module's cell pad, so the grid compiled here is the one the menu loads", () => {
		expect(MARKUP_TOOL).toContain("const cellWidth = (columns * 12 - 2 * inset) / across;");
		expect(MARKUP_TOOL).toContain("return Math.max(0, Math.round((cellWidth - 24 - 1) / 2));");
	});

	it.each(
		["Sudoku", "Crossword", "Maze"].flatMap((label) => [32, 42, 48].map((columns) => [label, columns] as const)),
	)("draws %s with square cells on a %i-column printer", async (label, columns) => {
		const name = `${label.toLowerCase()}-${columns}`;
		const agent = await prisma.agent.create({ data: { name: `${name}-${process.pid}` } });
		const device = await prisma.device.create({ data: { agentId: agent.id, name, port: "COM12", columns } });

		const result = await preview(
			device.id,
			exampleMarkup(label, { deviceName: device.name, columns, codepage: device.codepage }),
		);

		expect(result.errors).toEqual([]);
		const grids = (result.lines ?? []).flatMap((line) => line.blocks).filter((block) => block.kind === "RASTER");
		expect(grids).toHaveLength(1);
		const markup = exampleMarkup(label, { deviceName: device.name, columns, codepage: device.codepage });
		const rows = markup.split("<row>").length - 1;
		const across = (markup.split("<cell").length - 1) / rows;
		const { width, height } = pngSize(grids[0].png);
		expect(width).toBe(columns * 12);
		const tall = height / rows;
		const wide = width / across;
		expect(Math.abs(tall - wide) / wide).toBeLessThan(0.03);
	});
});
