import { describe, expect, it } from "vitest";
import { blockBoxStyle, lines, markerRows, placementStyle } from "@/app/(panel)/tools/paper-spacing";

describe("markerRows", () => {
	it("draws one marker for a feed while feed lines are hidden", () => {
		expect(markerRows("feed 3", 3, false)).toEqual(["feed 3"]);
	});

	it("draws a feed as the blank lines it leaves, each carrying the marker, while they are shown", () => {
		expect(markerRows("feed 3", 3, true)).toEqual(["feed 3", "feed 3", "feed 3"]);
	});

	it("keeps one marker for a line that feeds nothing, whatever the switch says", () => {
		expect(markerRows("cut (full)", 0, true)).toEqual(["cut (full)"]);
		expect(markerRows(null, 0, true)).toEqual([]);
	});
});

/** A block taking the paper given, with no room around it. */
const room = (paperLines: number) => ({ paperLines, feedBeforeLines: 0, insetLeftFraction: 0, insetRightFraction: 0 });

describe("lines", () => {
	it("measures a count of lines, a part of one included, in the sheet's own line height", () => {
		expect(lines(2.5, "2.5ch")).toBe("calc(2.5 * 2.5ch)");
	});
});

describe("placementStyle", () => {
	it("puts the feed before above the picture and the insets beside it", () => {
		expect(
			placementStyle({ ...room(2), feedBeforeLines: 0.5, insetLeftFraction: 0.25, insetRightFraction: 0.125 }, "20px"),
		).toEqual({
			marginTop: "calc(0.5 * 20px)",
			marginLeft: "25%",
			marginRight: "12.5%",
		});
	});

	it("adds nothing for a block with no room around it", () => {
		expect(placementStyle(room(2), "20px")).toEqual({});
	});
});

describe("blockBoxStyle", () => {
	it("sizes a block to the paper it really takes, a part of a line included", () => {
		expect(blockBoxStyle(room(85 / 30), "30px")).toEqual({ height: `calc(${85 / 30} * 30px)`, lineHeight: 0 });
	});
});
