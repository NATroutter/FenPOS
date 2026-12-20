import { describe, expect, it } from "vitest";
import { readAttributes } from "@/lib/markup/attributes";
import { MARKUP_ERRORS, MarkupError } from "@/lib/markup/errors";
import { largest, outsideSpacing, overriding, readSides } from "@/lib/markup/spacing";
import { MARGIN, PAD, TAGS } from "@/lib/markup/tags";

const read = (tag: string, written: Record<string, string>) =>
	readAttributes(
		tag,
		Object.entries(written).map(([name, value], index) => ({ name, value, column: 10 + index * 10 })),
		TAGS[tag].attributes,
		1,
		1,
	);

const refusal = (work: () => unknown): MarkupError => {
	try {
		work();
	} catch (thrown) {
		if (thrown instanceof MarkupError) {
			return thrown;
		}
		throw thrown;
	}
	throw new Error("expected a refusal");
};

describe("the margin and pad shorthands", () => {
	it("reads one to four values the way CSS does", () => {
		expect(readSides(read("image", { margin: "5" }), MARGIN)).toEqual({ top: 5, right: 5, bottom: 5, left: 5 });
		expect(readSides(read("image", { margin: "5,-10" }), MARGIN)).toEqual({ top: 5, right: -10, bottom: 5, left: -10 });
		expect(readSides(read("image", { margin: "1, 2, 3" }), MARGIN)).toEqual({ top: 1, right: 2, bottom: 3, left: 2 });
		expect(readSides(read("image", { margin: "1,2,3,4" }), MARGIN)).toEqual({ top: 1, right: 2, bottom: 3, left: 4 });
	});

	it("lets a side written on its own beat the shorthand, in either order", () => {
		const before = read("image", { "margin-left": "9", margin: "1,2,3,4" });
		const after = read("image", { margin: "1,2,3,4", "margin-left": "9" });
		expect(readSides(before, MARGIN)).toEqual({ top: 1, right: 2, bottom: 3, left: 9 });
		expect(readSides(after, MARGIN)).toEqual(readSides(before, MARGIN));
	});

	it("leaves a side nothing set at null", () => {
		expect(readSides(read("image", { "pad-bottom": "6" }), PAD)).toEqual({
			top: null,
			right: null,
			bottom: 6,
			left: null,
		});
	});

	it("refuses more than four values, anything but numbers, and a value past its range", () => {
		for (const value of ["1,2,3,4,5", "x", "1,,2", "1 2", "241", ",1", "1,"]) {
			const thrown = refusal(() => read("image", { margin: value }));
			expect(thrown.code, value).toBe(MARKUP_ERRORS.invalidAttribute);
			expect(thrown.message, value).toBe(
				`<image> margin=${value} is not accepted; expected 1 to 4 whole numbers from -240 to 240, separated by commas`,
			);
		}
		expect(refusal(() => read("image", { pad: "-1" })).message).toMatch(/from 0 to 240/);
		expect(refusal(() => read("image", { "pad-top": "-1" })).message).toMatch(/from 0 to 240/);
		expect(refusal(() => read("image", { "margin-top": "-241" })).message).toMatch(/from -240 to 240/);
	});
});

describe("outsideSpacing", () => {
	it("adds a pad to the margin on an element with no border to pad inside of", () => {
		expect(outsideSpacing(read("image", { margin: "10", "pad-top": "6" }), false)).toEqual({
			top: 16,
			right: 10,
			bottom: 10,
			left: 10,
		});
	});

	it("leaves the pad out on an element that pads inside its border", () => {
		expect(outsideSpacing(read("box", { margin: "10", pad: "6" }), true)).toEqual({
			top: 10,
			right: 10,
			bottom: 10,
			left: 10,
		});
		expect(outsideSpacing(read("box", { pad: "6" }), true)).toBeUndefined();
	});

	it("is undefined when nothing was written", () => {
		expect(outsideSpacing(read("image", {}), false)).toBeUndefined();
	});
});

describe("combining the room of several elements", () => {
	it("takes the largest set on each side of a shared line", () => {
		expect(
			largest([
				{ top: 4, right: null, bottom: -6, left: null },
				undefined,
				{ top: -2, right: 3, bottom: null, left: null },
			]),
		).toEqual({ top: 4, right: 3, bottom: -6, left: null });
	});

	it("lets an element's own side override what encloses it", () => {
		expect(
			overriding({ top: 1, right: null, bottom: null, left: null }, { top: 9, right: 9, bottom: null, left: null }),
		).toEqual({ top: 1, right: 9, bottom: null, left: null });
	});
});
