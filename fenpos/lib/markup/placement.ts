import type { ImageRaster } from "@/lib/assets/dither";
import { LINE_PITCH_DOTS } from "@/lib/markup/blocks";
import type { Node } from "@/lib/markup/document";
import { MARKUP_ERRORS, MarkupError } from "@/lib/markup/errors";
import { added, largest, type Sides } from "@/lib/markup/spacing";
import type { Side } from "@/lib/markup/tags";

/**
 * Where a block the printer prints sits on the paper: the dots fed before and after it, and the dots
 * its print area is narrowed by on the left and right.
 *
 * This is what crosses the wire, rather than the attributes it came from, so the agent never has
 * to know what a margin or a pad is.
 */
export interface Placement {
	feedBefore: number;
	feedAfter: number;
	insetLeft: number;
	insetRight: number;
}

/** No room around a block, and nothing fed after it. */
export const UNPLACED: Placement = { feedBefore: 0, feedAfter: 0, insetLeft: 0, insetRight: 0 };

/**
 * The dots that take the paper from the bottom of a block to the next whole line.
 *
 * @param from where the block's room begins, the feed before it included
 * @param height the block's own height
 */
export function toWholeLine(from: number, height: number): number {
	return (LINE_PITCH_DOTS - ((from + height) % LINE_PITCH_DOTS)) % LINE_PITCH_DOTS;
}

/**
 * The whole lines of paper a placed block costs: its feeds and its own height, rounded up.
 *
 * The same sum the preview draws and the agent feeds, so the three agree by construction.
 */
export function placedLines(heightDots: number, placement: Placement): number {
	return Math.ceil((placement.feedBefore + heightDots + placement.feedAfter) / LINE_PITCH_DOTS);
}

/**
 * Refuses room beside a block that leaves it none of the width it has to print in.
 *
 * @param tag the block's tag, without its brackets
 * @param beside the dots its left and right room take together
 * @param offered the dots it has: the paper's, or what the block around it offers
 * @param of which of the two `offered` is, for the refusal to say
 * @param line the line its tag was written on
 * @param column the column its tag was written at
 * @throws MarkupError when the room takes all of it
 */
export function requireRoomBeside(
	tag: string,
	beside: number,
	offered: number,
	of: "paper" | "block",
	line: number,
	column: number,
): void {
	if (beside === 0 || beside < offered) {
		return;
	}
	const what = of === "paper" ? "dots this device's paper has" : "dots it is offered";
	throw new MarkupError(
		MARKUP_ERRORS.invalidAttribute,
		line,
		column,
		"margin",
		`This <${tag}> takes ${beside} dots of room beside it, which leaves nothing of the ${offered} ${what}. Take room off its sides.`,
	);
}

/**
 * Refuses a pad inside a box or a table's cells that leaves none of the width for what it holds.
 *
 * @param tag `box`, whose border and pad are measured against its own width, `table`, whose pad
 * is measured against its narrowest column, or `cell`, whose own pad is measured against its column
 * @param inside the dots its left and right border and pad take together, or a cell's pad
 * @param offered the dots the box is wide, or the narrowest column has
 * @param line the line its tag was written on
 * @param column the column its tag was written at
 * @throws MarkupError when the pad takes all of it
 */
export function requireRoomInside(
	tag: "box" | "table" | "cell",
	inside: number,
	offered: number,
	line: number,
	column: number,
): void {
	if (inside === 0 || inside < offered) {
		return;
	}
	const message =
		tag === "box"
			? `This <box> takes ${inside} dots of border and pad beside its content, which leaves nothing of the ${offered} dots it is wide.`
			: tag === "cell"
				? `This <cell> takes ${inside} dots of pad beside its content, which leaves nothing of the ${offered} dots its column has.`
				: `This <table> takes ${inside} dots of pad beside each cell's content, which leaves nothing of the ${offered} dots its narrowest column has.`;
	throw new MarkupError(MARKUP_ERRORS.invalidAttribute, line, column, "pad", `${message} Take pad off its sides.`);
}

/**
 * The lines of paper a placed block really takes: its feeds and its own height, not rounded.
 *
 * What the preview sizes a block by, since the next line prints where the last feed left the paper.
 * The budget still charges {@link placedLines}, a whole line for any part of one.
 */
export function paperLines(heightDots: number, placement: Placement): number {
	return (placement.feedBefore + heightDots + placement.feedAfter) / LINE_PITCH_DOTS;
}

/**
 * Places a symbol the printer draws, which has no blank edge this side can see to trim.
 *
 * A negative side is no room at all. A side left alone feeds nothing after the symbol, except after
 * a barcode, which is fed on to the next whole line as the agent does when told nothing.
 *
 * @param heightDots the symbol's measured height
 * @param spacing the room asked for, or undefined for none
 * @param roundsByDefault whether the bottom is fed on to the next whole line when nothing sets it
 */
export function placeSymbol(heightDots: number, spacing: Sides | undefined, roundsByDefault: boolean): Placement {
	const feedBefore = added(spacing?.top);
	const bottom = spacing?.bottom ?? null;
	return {
		feedBefore,
		feedAfter: bottom !== null ? added(bottom) : roundsByDefault ? toWholeLine(feedBefore, heightDots) : 0,
		insetLeft: added(spacing?.left),
		insetRight: added(spacing?.right),
	};
}

/**
 * Places a raster: a negative side trims that many blank rows or columns off its edge, as many as
 * it has and never more, and a positive one is room around it. The bottom of a raster is fed on to
 * the next whole line unless something sets it.
 *
 * At least one row and one column is always kept, because a raster of no dots is not one the
 * printer can be sent.
 *
 * @param raster the dots
 * @param spacing the room asked for, or undefined for none
 * @returns the raster, trimmed where asked, and where it sits
 */
export function placeRaster(
	raster: ImageRaster,
	spacing: Sides | undefined,
): { raster: ImageRaster; placement: Placement } {
	const cut: Record<Side, number> = { top: 0, right: 0, bottom: 0, left: 0 };
	const top = spacing?.top ?? 0;
	const bottom = spacing?.bottom ?? 0;
	const left = spacing?.left ?? 0;
	const right = spacing?.right ?? 0;
	if (top < 0) {
		cut.top = Math.min(-top, blankRows(raster, "top"), raster.heightDots - 1);
	}
	if (bottom < 0) {
		cut.bottom = Math.min(-bottom, blankRows(raster, "bottom"), raster.heightDots - 1 - cut.top);
	}
	if (left < 0) {
		cut.left = Math.min(-left, blankColumns(raster, "left"), raster.widthDots - 1);
	}
	if (right < 0) {
		cut.right = Math.min(-right, blankColumns(raster, "right"), raster.widthDots - 1 - cut.left);
	}
	const trimmed = trimRaster(raster, cut);
	const feedBefore = added(top);
	const bottomSet = spacing?.bottom ?? null;
	return {
		raster: trimmed,
		placement: {
			feedBefore,
			feedAfter: bottomSet !== null ? added(bottomSet) : toWholeLine(feedBefore, trimmed.heightDots),
			insetLeft: added(left),
			insetRight: added(right),
		},
	};
}

/**
 * The room a drawn line takes above and below itself: the largest any element at its top asked for.
 *
 * Only the line's own elements count, through the styling, alignment and wrapping around them, and
 * not what sits inside a block on it: a block lays the room of what it holds out inside itself.
 * The left and right are left out, because the layout already put that room beside each element.
 *
 * @param nodes one line's nodes
 * @returns the top and bottom, either null where nothing on the line set it
 */
export function lineSpacing(nodes: Node[]): Sides {
	const found: (Sides | undefined)[] = [];
	const walk = (list: Node[]): void => {
		for (const node of list) {
			switch (node.kind) {
				case "scope":
					found.push(node.spacing);
					walk(node.children);
					break;
				case "align":
				case "wrap":
					walk(node.children);
					break;
				case "image":
				case "check":
				case "block":
				case "rule":
					found.push(node.spacing);
					break;
				default:
					break;
			}
		}
	};
	walk(nodes);
	const sides = largest(found);
	return { top: sides.top, right: null, bottom: sides.bottom, left: null };
}

/** Whether a dot is ink. Rows are packed most significant bit first, each padded to a byte. */
function inked(raster: ImageRaster, x: number, y: number): boolean {
	const stride = Math.ceil(raster.widthDots / 8);
	return (raster.packed[y * stride + (x >> 3)] & (0x80 >> (x & 7))) !== 0;
}

/** How many rows at the top or bottom of a raster hold no ink. */
export function blankRows(raster: ImageRaster, edge: "top" | "bottom"): number {
	let count = 0;
	while (count < raster.heightDots) {
		const y = edge === "top" ? count : raster.heightDots - 1 - count;
		for (let x = 0; x < raster.widthDots; x++) {
			if (inked(raster, x, y)) {
				return count;
			}
		}
		count++;
	}
	return count;
}

/** How many columns at the left or right of a raster hold no ink. */
export function blankColumns(raster: ImageRaster, edge: "left" | "right"): number {
	let count = 0;
	while (count < raster.widthDots) {
		const x = edge === "left" ? count : raster.widthDots - 1 - count;
		for (let y = 0; y < raster.heightDots; y++) {
			if (inked(raster, x, y)) {
				return count;
			}
		}
		count++;
	}
	return count;
}

/**
 * A raster with rows and columns cut off its edges.
 *
 * @param raster the dots
 * @param cut how many to cut off each edge, which the caller has already kept inside the raster
 * @returns the same raster when nothing is cut, a new one otherwise
 */
export function trimRaster(raster: ImageRaster, cut: Record<Side, number>): ImageRaster {
	if (cut.top === 0 && cut.right === 0 && cut.bottom === 0 && cut.left === 0) {
		return raster;
	}
	const widthDots = raster.widthDots - cut.left - cut.right;
	const heightDots = raster.heightDots - cut.top - cut.bottom;
	const stride = Math.ceil(widthDots / 8);
	const packed = Buffer.alloc(stride * heightDots);
	for (let y = 0; y < heightDots; y++) {
		for (let x = 0; x < widthDots; x++) {
			if (inked(raster, x + cut.left, y + cut.top)) {
				packed[y * stride + (x >> 3)] |= 0x80 >> (x & 7);
			}
		}
	}
	return { widthDots, heightDots, packed };
}
