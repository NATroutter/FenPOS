import { describe, expect, it } from "vitest";
import { parseDocument } from "@/lib/markup/parser";
import {
	blankColumns,
	blankRows,
	lineSpacing,
	paperLines,
	placedLines,
	placeRaster,
	placeSymbol,
	toWholeLine,
} from "@/lib/markup/placement";
import { Canvas } from "@/lib/raster/canvas";

/** A 40 by 30 raster with one dot of ink at (10, 5) and one at (29, 19). */
const dotted = (() => {
	const canvas = new Canvas(40, 30);
	canvas.set(10, 5);
	canvas.set(29, 19);
	return canvas.pack();
})();

const SIDES = (top: number | null, right: number | null, bottom: number | null, left: number | null) => ({
	top,
	right,
	bottom,
	left,
});

describe("placement", () => {
	it("counts the blank rows and columns at each edge", () => {
		expect(blankRows(dotted, "top")).toBe(5);
		expect(blankRows(dotted, "bottom")).toBe(10);
		expect(blankColumns(dotted, "left")).toBe(10);
		expect(blankColumns(dotted, "right")).toBe(10);
	});

	it("feeds on to the next whole line from wherever a block ends", () => {
		expect(toWholeLine(0, 100)).toBe(20);
		expect(toWholeLine(30, 100)).toBe(20);
		expect(toWholeLine(0, 60)).toBe(0);
	});

	it("costs the feeds and the block together, rounded up", () => {
		expect(placedLines(100, { feedBefore: 30, feedAfter: 20, insetLeft: 0, insetRight: 0 })).toBe(5);
		expect(placedLines(24, { feedBefore: 3, feedAfter: 4, insetLeft: 0, insetRight: 0 })).toBe(2);
	});

	it("measures the paper a block really takes, without rounding, for the preview to draw", () => {
		expect(paperLines(75, { feedBefore: 10, feedAfter: 0, insetLeft: 0, insetRight: 0 })).toBe(85 / 30);
		expect(paperLines(100, { feedBefore: 30, feedAfter: 20, insetLeft: 0, insetRight: 0 })).toBe(5);
	});

	it("trims no more than the blank edge, however much is asked", () => {
		const placed = placeRaster(dotted, SIDES(-240, -240, -240, -240));

		expect(placed.raster.widthDots).toBe(20);
		expect(placed.raster.heightDots).toBe(15);
		expect(blankRows(placed.raster, "top")).toBe(0);
		expect(blankColumns(placed.raster, "right")).toBe(0);
	});

	it("keeps one row and one column of a raster with no ink at all", () => {
		const empty = new Canvas(16, 8).pack();
		const placed = placeRaster(empty, SIDES(-240, -240, -240, -240));

		expect(placed.raster.widthDots).toBe(1);
		expect(placed.raster.heightDots).toBe(1);
	});

	it("turns positive room into feeds and insets, and leaves the dots alone", () => {
		const placed = placeRaster(dotted, SIDES(12, 24, null, 6));

		expect(placed.raster).toBe(dotted);
		expect(placed.placement).toEqual({ feedBefore: 12, feedAfter: 18, insetLeft: 6, insetRight: 24 });
	});

	it("rounds only a barcode's bottom when nothing sets it, and reads a negative side as none", () => {
		expect(placeSymbol(100, undefined, true).feedAfter).toBe(20);
		expect(placeSymbol(100, undefined, false).feedAfter).toBe(0);
		expect(placeSymbol(100, SIDES(-30, -30, -30, -30), true)).toEqual({
			feedBefore: 0,
			feedAfter: 0,
			insetLeft: 0,
			insetRight: 0,
		});
	});

	it("takes the largest room either side of a line from its own elements, not from inside a block", () => {
		const images = parseDocument("<image margin-top=6>a</image><bold><image margin=12,0,3>b</image></bold>").nodes;
		const box = parseDocument("<box margin-bottom=9>\n<bar value=1 margin=60>\n</box>").nodes;

		expect(lineSpacing(images)).toEqual({ top: 12, right: null, bottom: 3, left: null });
		expect(lineSpacing(box)).toEqual({ top: null, right: null, bottom: 9, left: null });
	});
});
