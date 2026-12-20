"use client";

import { type BlockRoom, blockBoxStyle, placementStyle } from "@/app/(panel)/tools/paper-spacing";
import { DitheredImage } from "@/components/panel/dithered-image";

/**
 * An `<image>` as it will come out of the printer.
 *
 * **Nothing is dithered or measured here.** The PNG is the finished 1-bit raster — for a stored
 * image at the paper's own width, the very raster the agent was sent — rendered server-side by
 * `lib/assets/preview.ts` and sized by `lib/markup/images.ts`, the module the compiler charged the
 * line budget with. Deciding any of that in the browser would be a second answer to a question the
 * print path has already answered, and the two would disagree the first time either side changed.
 *
 * Same division of labour as `SymbolPreview` beside it, and for the same reason: this component's
 * whole job is to place a finished image on the paper at the size the paper says.
 */

/**
 * One image, drawn the size it will print.
 *
 * **Each side is measured in the unit the paper measures that side in.** The sheet is a grid of
 * characters, a column 12 dots wide and a line 30 dots of paper, and on screen those two scales
 * differ by about 3% (a monospace character is about 0.6 of the type size, a row 1.45 of it).
 * So the width is the image's share of the paper's *printable width*, which is what answers "does
 * this fit across my 32 columns", and the height is the lines its dots really cover. Taking both
 * from one scale is what drew symbols half again too wide before `SymbolPreview` was made to stop
 * doing it.
 *
 * The block around it is as tall as the paper the image and its feeds really take. When nothing sets
 * its bottom the paper is fed on to the next whole line, so the block can stand up to a line taller
 * than the dots, and that leftover is real: it is paper the receipt feeds and the image does not ink.
 *
 * The picture is therefore drawn to both figures rather than fitted inside them. That stretches it
 * by the same 3% or so every line of text on this sheet already has, which is too little to see,
 * and an image's job on a receipt is to occupy the paper it occupies.
 *
 * The room the job asked for is drawn at the same scale: the feed before as white paper above the
 * picture, the insets as paper kept clear either side of it, and the feed after as whatever of the
 * block is left below it.
 */
export function ImagePreview({
	reference,
	png,
	inkedLines,
	widthFraction,
	lineHeightPx,
	room,
}: {
	/**
	 * What the tag named: a stored image, or a URL.
	 *
	 * Not called `ref`, which it is on the wire: React treats a prop of that name as a ref rather
	 * than as a value, so a string arriving under it would never reach this function.
	 */
	reference: string;
	/** The dithered raster, as a data URI. */
	png: string;
	/** Lines its dots really cover, before the budget rounded them up to a whole one. */
	inkedLines: number;
	/** Its printed width as a share of the paper's own, where 1 is the full sheet. */
	widthFraction: number;
	/** The preview's own line height, so the image occupies the paper it takes. */
	lineHeightPx: number;
	/** The paper it takes and the feeds and insets around it. */
	room: BlockRoom;
}) {
	return (
		<div style={blockBoxStyle(room, lineHeightPx)}>
			{/* `display` is set rather than left alone: Tailwind's preflight makes every image a
			    block, and a block ignores the line's alignment and sits hard against the left of the
			    paper however the element was aligned. Inline is what lets a centred logo be centred
			    by the same rule that centres a centred line of text. */}
			<DitheredImage
				src={png}
				alt={`${reference}, dithered as it will print`}
				style={{
					display: "inline-block",
					// Clamped for the same reason a symbol's is, though nothing can currently reach
					// it: the tag's argument is a percentage of the paper and stops at 100.
					width: `${Math.min(widthFraction, 1) * 100}%`,
					height: `${inkedLines * lineHeightPx}px`,
					verticalAlign: "top",
					...placementStyle(room, lineHeightPx),
				}}
			/>
		</div>
	);
}
