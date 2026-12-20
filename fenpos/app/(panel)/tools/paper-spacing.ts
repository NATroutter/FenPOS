import type { CSSProperties } from "react";

/**
 * The rows of grey marker a line of the paper preview draws under whatever it printed.
 *
 * A `<feed lines=N>` leaves N blank lines of paper. With feed lines shown, the preview draws each of
 * them, every one carrying the same marker, so the sheet is as long as the paper will be. With them
 * hidden it draws the one marker it always has, which keeps a long feed from pushing the rest of the
 * receipt off the screen.
 *
 * @param marker what the line's non-printing directives say, or null when it has none
 * @param feedLines the blank lines the line's feeds leave
 * @param showFeedLines whether to draw each of those lines
 * @returns one marker text per row to draw
 */
export function markerRows(marker: string | null, feedLines: number, showFeedLines: boolean): string[] {
	if (marker === null) {
		return [];
	}
	if (!showFeedLines || feedLines <= 1) {
		return [marker];
	}
	return Array.from({ length: feedLines }, () => marker);
}

/** The room around a block, as the paper preview reads it off the compile. */
export interface BlockRoom {
	/**
	 * Lines of paper the block really takes, its feeds included and not rounded up. What its box on
	 * the sheet is sized by, since the next line prints where the last feed left the paper.
	 */
	paperLines: number;
	/** Lines of paper fed above the block before it prints, which may be a fraction of one. */
	feedBeforeLines: number;
	/** The share of the paper's width kept clear to the block's left. */
	insetLeftFraction: number;
	/** The share of the paper's width kept clear to its right. */
	insetRightFraction: number;
}

/**
 * The box a block occupies on the sheet: as tall as the paper it really takes.
 *
 * `lineHeight: 0` because the picture inside is inline and would otherwise sit on a text baseline,
 * leaving a descender's worth of paper under it that nothing prints on.
 *
 * @param room the block's measured room, carrying the paper it takes
 * @param lineHeight the preview's own line height, as a CSS length
 */
export function blockBoxStyle(room: BlockRoom, lineHeight: string): CSSProperties {
	return { height: lines(room.paperLines, lineHeight), lineHeight: 0 };
}

/**
 * A number of the preview's lines as one CSS length.
 *
 * @param count how many lines, which may be a fraction of one
 * @param lineHeight the preview's own line height, as a CSS length
 */
export function lines(count: number, lineHeight: string): string {
	return `calc(${count} * ${lineHeight})`;
}

/**
 * Places a block's picture inside the paper it takes, with the room the job asked for.
 *
 * The feed before is white paper above the picture, at the same scale the picture is drawn at. The
 * insets are margins of the paper's own width either side of it, which the line's alignment then
 * places as one: the printer narrows its print area by the same dots and aligns inside what is left,
 * and both come to the same position. Whatever is left below the picture is the feed after.
 *
 * @param room the feeds and insets the compile measured
 * @param lineHeight the preview's own line height, as a CSS length
 * @returns the style for the picture, empty when there is no room to show
 */
export function placementStyle(room: BlockRoom, lineHeight: string): CSSProperties {
	const style: CSSProperties = {};
	if (room.feedBeforeLines > 0) {
		style.marginTop = lines(room.feedBeforeLines, lineHeight);
	}
	if (room.insetLeftFraction > 0) {
		style.marginLeft = `${room.insetLeftFraction * 100}%`;
	}
	if (room.insetRightFraction > 0) {
		style.marginRight = `${room.insetRightFraction * 100}%`;
	}
	return style;
}
