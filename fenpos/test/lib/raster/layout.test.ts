import { describe, expect, it } from "vitest";
import { MARKUP_ERRORS, MarkupError } from "@/lib/markup/errors";
import { parseDocument } from "@/lib/markup/parser";
import { Canvas } from "@/lib/raster/canvas";
import { bundledFace, typefaceFor } from "@/lib/raster/fonts";
import { type LayoutContext, renderRasterLine } from "@/lib/raster/layout";
import { context } from "../../helpers/layout-context";
import { ascii, expectRasterToMatchGolden } from "../../helpers/pbm";

describe("renderRasterLine", () => {
	it("draws a configured-font line the paper's width, one row tall", () => {
		const raster = renderRasterLine(parseDocument("<text font=mono size=40>Good morning</text>").nodes, context);

		expect(raster.widthDots).toBe(384);
		expect(raster.heightDots).toBe(typefaceFor(bundledFace(), 40).cellHeight);
		expectRasterToMatchGolden(raster, "font-line");
	});

	it("puts an inline image beside text, centred", () => {
		const raster = renderRasterLine(
			parseDocument("<align to=center><image>icon</image> ASTRONOMY</align>").nodes,
			context,
		);

		expect(raster.heightDots).toBe(24);
		expectRasterToMatchGolden(raster, "inline-image");
	});

	/**
	 * A width on the tag still means that share of the paper, even on a line drawn here: only a tag
	 * with no width at all falls back to the image's own size.
	 */
	it("draws an image at the width its tag asked for, rather than at its own", () => {
		const half = new Canvas(192, 96);
		half.rect(0, 0, 192, 96, 2);
		const stamp = new Canvas(40, 20);
		stamp.rect(0, 0, 40, 20, 2);
		const withHalf: LayoutContext = {
			...context,
			images: new Map([
				["icon", { width: 40, height: 20, natural: stamp.pack(), inline: new Map([[192, half.pack()]]) }],
			]),
		};

		expect(() => renderRasterLine(parseDocument("<image width=50>icon</image> x").nodes, context)).toThrow(
			/resolveImages/,
		);
		expect(renderRasterLine(parseDocument("<image width=50>icon</image> x").nodes, withHalf).heightDots).toBe(96);
	});

	it("wraps a long configured-font line", () => {
		const raster = renderRasterLine(
			parseDocument("<text font=mono size=30>one two three four five six seven eight nine ten</text>").nodes,
			context,
		);

		expect(raster.heightDots).toBeGreaterThan(typefaceFor(bundledFace(), 30).cellHeight);
	});

	/**
	 * A regression for align carrying across a block that interrupts a line it owns: the row after
	 * the rule has to keep the align the wrapper set, rather than falling back to the default the
	 * way a fresh sequence would.
	 */
	it("keeps text after a rule centred when an align wraps both", () => {
		const centred = renderRasterLine(parseDocument("<align to=center>a</align>").nodes, context);
		const wrapped = renderRasterLine(parseDocument("<align to=center>a\n<hr>\na</align>").nodes, context);

		const leftmostInk = (raster: typeof centred, yStart: number, yEnd: number): number => {
			const canvas = new Canvas(raster.widthDots, raster.heightDots);
			canvas.blit(raster, 0, 0);
			for (let x = 0; x < raster.widthDots; x++) {
				for (let y = yStart; y < yEnd; y++) {
					if (canvas.get(x, y)) return x;
				}
			}
			return -1;
		};

		const centredInk = leftmostInk(centred, 0, centred.heightDots);
		const lastRowInk = leftmostInk(wrapped, wrapped.heightDots - 24, wrapped.heightDots);

		expect(centredInk).toBeGreaterThan(0);
		expect(lastRowInk).toBe(centredInk);
	});
});

/** The first and last inked column and row of a raster, or null for a blank one. */
function inkBounds(raster: ReturnType<typeof renderRasterLine>) {
	const canvas = new Canvas(raster.widthDots, raster.heightDots);
	canvas.blit(raster, 0, 0);
	let left = Number.POSITIVE_INFINITY;
	let right = -1;
	let top = Number.POSITIVE_INFINITY;
	let bottom = -1;
	for (let y = 0; y < raster.heightDots; y++) {
		for (let x = 0; x < raster.widthDots; x++) {
			if (canvas.get(x, y)) {
				left = Math.min(left, x);
				right = Math.max(right, x);
				top = Math.min(top, y);
				bottom = Math.max(bottom, y);
			}
		}
	}
	return right < 0 ? null : { left, right, top, bottom };
}

/** Lays one document out as a drawn line. */
const drawn = (markup: string) => renderRasterLine(parseDocument(markup).nodes, context);

describe("the room around a drawn element", () => {
	it("moves a block right by its left margin, and narrows it by both", () => {
		const plain = inkBounds(drawn("<bar value=100>"));
		const moved = inkBounds(drawn("<bar value=100 margin-left=24 margin-right=36>"));

		expect(plain?.left).toBe(0);
		expect(moved?.left).toBe(24);
		expect(moved?.right).toBe(383 - 36);
	});

	it("reads the shorthand in CSS order and lets a longhand beat it, written either side", () => {
		const shorthand = inkBounds(drawn('<bar value=100 margin="0, 36, 0, 24">'));
		const before = inkBounds(drawn("<bar value=100 margin-left=12 margin=0,36,0,24>"));
		const after = inkBounds(drawn("<bar value=100 margin=0,36,0,24 margin-left=12>"));

		expect(shorthand).toMatchObject({ left: 24, right: 383 - 36 });
		expect(before?.left).toBe(12);
		expect(after?.left).toBe(12);
	});

	it("centres a block inside the width its margins leave, not inside the paper", () => {
		const box = (margin: string) => inkBounds(drawn(`<align to=center><box width=50 ${margin}>\nA\n</box></align>`));
		const centred = box("");
		const shifted = box("margin-left=96");

		// Half of the 384 dots is a 192-dot box centred at 96. With 96 dots taken off the left, its
		// width is half of the 288 that are left and it is centred in them: 96 + (288 - 144) / 2.
		expect(centred?.left).toBe(96);
		expect(shifted?.left).toBe(96 + 72);
	});

	it("puts room beside an inline image as a gap in its row", () => {
		const plain = inkBounds(drawn("<image>icon</image>x"));
		const spaced = inkBounds(drawn("<image margin-left=30>icon</image>x"));

		expect(plain?.left).toBe(0);
		expect(spaced?.left).toBe(30);
	});

	it("never trims ink with a negative inline margin", () => {
		const a = inkBounds(drawn("<text font=mono size=24>ab</text><image>icon</image>"));
		const pulled = inkBounds(drawn("<text font=mono size=24>ab</text><image margin-left=-240>icon</image>"));

		// The stamp's outline is ink on its very first column, so nothing of it can be taken away.
		expect(pulled?.right).toBe(a?.right);
	});

	it("pads a box inside its border in dots, side by side", () => {
		const even = drawn("<box pad=12>\nA\n</box>");
		const uneven = drawn("<box pad=0,0,30,0>\nA\n</box>");

		expect(even.heightDots).toBe(24 + 2 * (1 + 12));
		expect(uneven.heightDots).toBe(24 + 2 + 30);
	});

	it("draws the room above and below an element nested in a block, and ignores a negative one", () => {
		const plain = drawn("<box>\n<bar value=100>\n</box>");
		const roomy = drawn("<box>\n<bar value=100 margin=12,0>\n</box>");
		const negative = drawn("<box>\n<bar value=100 margin=-12,0>\n</box>");

		expect(roomy.heightDots).toBe(plain.heightDots + 24);
		expect(negative.heightDots).toBe(plain.heightDots);
	});

	it("moves text in the printer's own font inside a block by its margin", () => {
		const plain = inkBounds(drawn("<box border=none pad=0>\n<text font=a>A</text>\n</box>"));
		const moved = inkBounds(drawn("<box border=none pad=0>\n<text font=a margin-left=24>A</text>\n</box>"));

		expect(moved?.left).toBe((plain?.left ?? 0) + 24);
	});

	it("puts the top of text spanning lines in a block above its first row and the bottom below its last", () => {
		const plain = drawn("<box border=none pad=0>\n<text font=a>A\nB</text>\n</box>");
		const roomy = drawn("<box border=none pad=0>\n<text font=a margin=12,0,18>A\nB</text>\n</box>");

		expect(roomy.heightDots).toBe(plain.heightDots + 12 + 18);
		expect(drawn("<box border=none pad=0>\n<text font=a margin=12,0,18>\nA\nB\n</text>\n</box>").heightDots).toBe(
			roomy.heightDots,
		);
	});

	it("moves every line of text spanning lines in a block by its left margin, as a block's margin does", () => {
		const leftInk = (raster: ReturnType<typeof drawn>, top: number, bottom: number) => {
			const canvas = new Canvas(raster.widthDots, raster.heightDots);
			canvas.blit(raster, 0, 0);
			for (let x = 0; x < raster.widthDots; x++) {
				for (let y = top; y < bottom; y++) {
					if (canvas.get(x, y)) return x;
				}
			}
			return -1;
		};
		const plain = drawn("<box border=none pad=0>\n<text font=a>A\nA</text>\n</box>");
		const moved = drawn("<box border=none pad=0>\n<text font=a margin-left=24>A\nA</text>\n</box>");

		expect(moved.heightDots).toBe(plain.heightDots);
		expect(leftInk(moved, 0, 24)).toBe(leftInk(plain, 0, 24) + 24);
		expect(leftInk(moved, 24, 48)).toBe(leftInk(plain, 24, 48) + 24);
	});

	it("never opens a row with the room after an element, and drops what does not fit at the edge", () => {
		// 30 columns and a 21-dot checkbox fill 381 of the 384 dots, so its 30 dots of room do not fit.
		expect(drawn(`${"x".repeat(30)}<check margin-right=30>`).heightDots).toBe(24);
	});

	it("carries the room before an element onto the row the element wraps to", () => {
		const leftInk = (raster: ReturnType<typeof drawn>) => {
			const canvas = new Canvas(raster.widthDots, raster.heightDots);
			canvas.blit(raster, 0, 0);
			for (let x = 0; x < raster.widthDots; x++) {
				for (let y = 24; y < raster.heightDots; y++) {
					if (canvas.get(x, y)) return x;
				}
			}
			return -1;
		};
		// 31 columns leave 12 dots, room for the 6 before the checkbox but not for the checkbox itself.
		const plain = drawn(`${"x".repeat(31)}<check>`);
		const spaced = drawn(`${"x".repeat(31)}<check margin-left=6>`);

		expect(spaced.heightDots).toBe(48);
		expect(leftInk(spaced)).toBe(leftInk(plain) + 6);
	});

	it("adds a pad to a margin on an element with no border", () => {
		const both = inkBounds(drawn("<bar value=100 margin-left=12 pad-left=12>"));

		expect(both?.left).toBe(24);
	});
});

describe("BoxNode", () => {
	it("frames its content with a single border and half-cell padding", () => {
		const raster = renderRasterLine(parseDocument("<box>\nHello\n</box>").nodes, context);

		expect(raster.widthDots).toBe(384);
		expect(raster.heightDots).toBe(24 + 2 * (1 + 6));
		expectRasterToMatchGolden(raster, "box-single");
	});

	it("draws double and thick borders and honours width and pad", () => {
		expectRasterToMatchGolden(
			renderRasterLine(parseDocument("<box width=50 border=double pad=0>\nA\n</box>").nodes, context),
			"box-double-half",
		);
		expectRasterToMatchGolden(
			renderRasterLine(parseDocument("<box border=thick pad=12>\nA\n</box>").nodes, context),
			"box-thick",
		);
	});

	it("nests a box in a box", () => {
		const raster = renderRasterLine(parseDocument("<box>\n<box border=none>\nA\n</box>\n</box>").nodes, context);

		expect(raster.heightDots).toBe(24 + 2 * 6 + 2 * 7);
	});

	it("centres a narrow box under align", () => {
		const raster = renderRasterLine(parseDocument("<align to=center><box width=50>\nA\n</box></align>").nodes, context);
		expectRasterToMatchGolden(raster, "box-centred");
	});

	/**
	 * A blank source line inside a box still holds one line of paper, exactly as it would outside
	 * one — the box's own opening and closing lines are not content lines and hold none.
	 */
	it("gives a blank line inside a box the height of one empty row", () => {
		const tight = renderRasterLine(parseDocument("<box>\nA\nB\n</box>").nodes, context);
		const spaced = renderRasterLine(parseDocument("<box>\nA\n\nB\n</box>").nodes, context);

		expect(spaced.heightDots).toBe(tight.heightDots + 24);
	});
});

/** What a call threw, for assertions about where an error points rather than only that it was one. */
function thrownBy(call: () => unknown): unknown {
	try {
		call();
	} catch (error) {
		return error;
	}
	return null;
}

describe("TableNode", () => {
	it("insets every cell by its pad in dots, side by side, and by 6 when it is left off", () => {
		const table = (pad: string) => drawn(`<table ${pad}>\n<row><cell>A</cell></row>\n</table>`);

		expect(table("").heightDots).toBe(24 + 2 + 2 * 6);
		expect(table("pad=0").heightDots).toBe(24 + 2);
		expect(table("pad=0,0,30,0").heightDots).toBe(24 + 2 + 30);
		// The first ink right of the table's left border, on the rows between its top and bottom ones.
		const textLeft = (raster: ReturnType<typeof drawn>) => {
			const canvas = new Canvas(raster.widthDots, raster.heightDots);
			canvas.blit(raster, 0, 0);
			for (let x = 1; x < raster.widthDots; x++) {
				for (let y = 1; y < raster.heightDots - 1; y++) {
					if (canvas.get(x, y)) return x;
				}
			}
			return -1;
		};
		expect(textLeft(table("pad=0 pad-left=40"))).toBe(textLeft(table("pad=0")) + 40);
	});

	it("draws a grid with equal columns", () => {
		const raster = renderRasterLine(
			parseDocument(
				"<table>\n<row><cell>a</cell><cell>b</cell><cell>c</cell></row>\n<row><cell>1</cell><cell>2</cell></row>\n</table>",
			).nodes,
			context,
		);

		expect(raster.heightDots).toBe(2 * (24 + 12) + 3);
		expectRasterToMatchGolden(raster, "table-equal");
	});

	it("sizes columns from the first row and splits the rest", () => {
		expectRasterToMatchGolden(
			renderRasterLine(
				parseDocument("<table>\n<row><cell width=50>wide</cell><cell>a</cell><cell>b</cell></row>\n</table>").nodes,
				context,
			),
			"table-sized",
		);
	});

	it("refuses sized columns over the width", () => {
		const draw = () =>
			renderRasterLine(
				parseDocument("<table>\n<row><cell width=70>a</cell><cell width=40>b</cell></row>\n</table>").nodes,
				context,
			);

		expect(draw).toThrow(MarkupError);
		expect(draw).toThrow(/the sized columns add up to 110%/);
		// The cell that took the table past its own width, so the caller is pointed at the one to shrink.
		expect(thrownBy(draw)).toMatchObject({
			code: MARKUP_ERRORS.invalidAttribute,
			line: 2,
			column: 29,
			detail: "width",
		});
	});

	it("draws a sudoku grid with group rules and shading", () => {
		const row = (cells: string[]) =>
			`<row>${cells.map((cell) => (cell === "." ? "<cell></cell>" : `<cell align=center shade=light>${cell}</cell>`)).join("")}</row>`;
		const rows = Array.from({ length: 9 }, (_, index) =>
			row(Array.from({ length: 9 }, (_, column) => ((index + column) % 3 === 0 ? String(column + 1) : "."))),
		);
		const raster = renderRasterLine(parseDocument(`<table group=3>\n${rows.join("\n")}\n</table>`).nodes, {
			...context,
			columns: 48,
		});

		expectRasterToMatchGolden(raster, "table-sudoku");
	});

	it("draws a row of empty cells one line tall, as tall as a row holding text", () => {
		const height = (cells: string) =>
			renderRasterLine(parseDocument(`<table>\n<row>${cells}</row>\n</table>`).nodes, context).heightDots;

		expect(height("<cell></cell><cell shade=black></cell>")).toBe(height("<cell>1</cell><cell shade=black></cell>"));
	});

	it("pads one cell by its own pad, over the table's on the sides it sets", () => {
		const height = (table: string, cell: string) =>
			renderRasterLine(
				parseDocument(`<table border=none ${table}>\n<row><cell ${cell}>1</cell><cell>2</cell></row>\n</table>`).nodes,
				context,
			).heightDots;

		// The row is as tall as its tallest cell, so the cell's 20 dots above and below set it.
		expect(height("pad=6", "pad=20")).toBe(24 + 40);
		// Only the top is the cell's own: its bottom keeps the table's 6.
		expect(height("pad=6", "pad-top=20")).toBe(24 + 20 + 6);
		// A cell padding less than the table leaves the row to its neighbour, which keeps the table's.
		expect(height("pad=10", "pad=0")).toBe(24 + 20);
	});

	it("refuses a cell whose own pad takes all of its column", () => {
		const draw = () =>
			renderRasterLine(
				parseDocument("<table>\n<row><cell pad=0,200>1</cell><cell>2</cell></row>\n</table>").nodes,
				context,
			);

		expect(draw).toThrow(/This <cell> takes 400 dots of pad/);
		expect(thrownBy(draw)).toMatchObject({ code: MARKUP_ERRORS.invalidAttribute, line: 2, column: 6 });
	});

	it("inverts a black cell and aligns vertically", () => {
		expectRasterToMatchGolden(
			renderRasterLine(
				parseDocument("<table>\n<row><cell shade=black>on</cell><cell valign=bottom>lo\nlo</cell></row>\n</table>")
					.nodes,
				context,
			),
			"table-shade-valign",
		);
	});
});

describe("GaugeNode", () => {
	it("draws an outlined bar filled to the percentage with the number after it", () => {
		expectRasterToMatchGolden(renderRasterLine(parseDocument("<bar value=38 width=80>").nodes, context), "gauge-38");
		expect(renderRasterLine(parseDocument("<bar value=0>").nodes, context).heightDots).toBe(24);
	});

	it("prints the number a leading zero was written as, not the digits", () => {
		const padded = renderRasterLine(parseDocument("<bar value=038 width=80>").nodes, context);

		expect(ascii(padded)).toBe(ascii(renderRasterLine(parseDocument("<bar value=38 width=80>").nodes, context)));
	});
});
