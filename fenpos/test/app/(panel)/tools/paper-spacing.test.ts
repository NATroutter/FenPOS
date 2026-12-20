import { describe, expect, it } from "vitest";
import { markerRows, placementStyle } from "@/app/(panel)/tools/paper-spacing";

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

describe("placementStyle", () => {
	it("puts the feed before above the picture and the insets beside it", () => {
		expect(placementStyle({ feedBeforeLines: 0.5, insetLeftFraction: 0.25, insetRightFraction: 0.125 }, 20)).toEqual({
			marginTop: "10px",
			marginLeft: "25%",
			marginRight: "12.5%",
		});
	});

	it("adds nothing for a block with no room around it", () => {
		expect(placementStyle({ feedBeforeLines: 0, insetLeftFraction: 0, insetRightFraction: 0 }, 20)).toEqual({});
	});
});
