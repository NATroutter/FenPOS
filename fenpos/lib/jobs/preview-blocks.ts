import "server-only";
import { rasterFor } from "@/lib/assets/asset-service";
import type { ImageRaster } from "@/lib/assets/dither";
import { rasterToPngDataUrl } from "@/lib/assets/preview";
import { type SymbolSpec, symbolPngDataUrl } from "@/lib/markup/blocks";
import { type CompileSettings, placeImage } from "@/lib/markup/compiler";
import type { Directive, Line } from "@/lib/markup/model";
import { type Placement, placedLines } from "@/lib/markup/placement";

/**
 * What a compiled line prints besides text: symbols, images, and lines drawn as dots.
 *
 * The panel's paper preview and the public preview endpoint both read a line through
 * {@link printedBlocks}, so the two can only show the same blocks at the same size.
 */

/** What every printed block carries, whichever kind it is. */
interface Printed {
	/** Lines charged against `maxOutputLines`, the feeds included and rounded up. */
	heightLines: number;
	/** The block's own height as the compiler placed it, between its feeds. */
	heightDots: number;
	placement: Placement;
}

/** One block printed on a line, before anything decides how to show it. */
export type PrintedBlock =
	| (Printed & { kind: "SYMBOL"; spec: SymbolSpec; widthDots: number })
	| (Printed & { kind: "IMAGE"; ref: string; raster: ImageRaster })
	| (Printed & { kind: "RASTER"; raster: ImageRaster });

/** One printed block as an API caller receives it: a picture, and where it sits, in printer dots. */
export interface PreviewPicture {
	kind: PrintedBlock["kind"];
	/** The picture, as a `data:image/png;base64,…` URI. Stretch it to `widthDots` by `heightDots`. */
	png: string;
	widthDots: number;
	heightDots: number;
	/** Dots of blank paper above and below it. */
	feedBefore: number;
	feedAfter: number;
	/** Dots kept clear at the paper's edges. The line's alignment applies between them. */
	insetLeft: number;
	insetRight: number;
}

/**
 * Collects the blocks printed on a line, in the order they appear.
 *
 * A symbol's size is read off the directive rather than measured again, and an image's comes from
 * `placeImage`, the function the compiler charged the budget with. Measuring either a second time
 * would produce the same numbers today and would be a second place for them to come from tomorrow.
 *
 * @param line the laid-out line
 * @param settings the compile settings, carrying the paper width and what the pre-pass resolved
 * @returns its blocks
 * @throws Error if an image reference was never resolved, which would mean this module and the
 *         pre-pass disagree about what the document names
 */
export async function printedBlocks(line: Line, settings: CompileSettings): Promise<PrintedBlock[]> {
	const blocks: PrintedBlock[] = [];

	for (const directive of line.directives) {
		const spec = symbolSpec(directive);
		if (spec !== null) {
			const { heightLines, heightDots, widthDots, placement } = directive as SymbolDirective;
			blocks.push({ kind: "SYMBOL", spec, heightLines, heightDots, widthDots, placement });
		} else if (directive.kind === "IMAGE") {
			blocks.push(await printedImage(directive, settings));
		} else if (directive.kind === "RASTER") {
			const { raster, heightLines, placement } = directive;
			blocks.push({ kind: "RASTER", raster, heightLines, heightDots: raster.heightDots, placement });
		}
	}

	return blocks;
}

/**
 * Draws the blocks printed on a line for an API caller.
 *
 * Every picture is a PNG, the symbols included, so a caller needs one decoder and no SVG renderer.
 *
 * @param line the laid-out line
 * @param settings the compile settings the line was laid out with
 * @returns the pictures, empty for a line of text
 * @throws SymbolEncodeError if the encoder refuses content it has already measured
 */
export async function previewPictures(line: Line, settings: CompileSettings): Promise<PreviewPicture[]> {
	const pictures: PreviewPicture[] = [];

	for (const block of await printedBlocks(line, settings)) {
		const drawn =
			block.kind === "SYMBOL"
				? { png: await symbolPngDataUrl(block.spec), widthDots: block.widthDots, heightDots: block.heightDots }
				: {
						png: await rasterToPngDataUrl(block.raster),
						widthDots: block.raster.widthDots,
						heightDots: block.raster.heightDots,
					};
		const { feedBefore, feedAfter, insetLeft, insetRight } = block.placement;
		pictures.push({ kind: block.kind, ...drawn, feedBefore, feedAfter, insetLeft, insetRight });
	}

	return pictures;
}

/**
 * Finds the dots one image will print, at the size the compiler charged for them.
 *
 * **Every raster here is one the print path produced or would produce.** A URL, and a stored image
 * at any width other than the paper's own, were dithered by the pre-pass and are already in
 * `settings.images`. Those are the rasters that will ride inside the job, so a preview cannot show
 * different dots from the ones that are sent. Everything left is a stored image at the paper's own
 * width, whose dots do not travel with the job because they went to the agent with its device
 * configuration. `rasterFor` is what produced those, and it is memoised by asset revision and width,
 * so asking it again here is a map lookup on any agent that has connected since.
 *
 * Its room comes from `placeImage`, which the compiler placed the image with, and a negative margin
 * has already trimmed the dots it hands back, so what is drawn is what is sent.
 *
 * @param directive the image, with the share of the paper it prints at and the room around it
 * @param settings the compile settings, carrying the paper width and what the pre-pass resolved
 * @returns the image as it prints
 * @throws Error if the reference was never resolved, which the compile would already have failed on:
 *         `resolveImages` must run first
 */
async function printedImage(
	directive: Extract<Directive, { kind: "IMAGE" }>,
	settings: CompileSettings,
): Promise<PrintedBlock> {
	const ref = directive.ref;
	if (!settings.images.has(ref)) {
		throw new Error(`The image '${ref}' was not resolved before previewing; resolveImages must run first`);
	}

	const { raster, widthDots, heightDots, placement } = placeImage(directive, settings);
	return {
		kind: "IMAGE",
		ref,
		raster: raster ?? (await rasterFor(ref, widthDots)),
		heightLines: placedLines(heightDots, placement),
		heightDots,
		placement,
	};
}

type SymbolDirective = Extract<Directive, { kind: "QR" | "BARCODE" | "PDF417" }>;

/**
 * Reads a directive as the symbol it prints, or null when it prints none.
 *
 * @param directive one of a line's directives
 * @returns what to draw, or null
 */
function symbolSpec(directive: Directive): SymbolSpec | null {
	switch (directive.kind) {
		case "QR":
			return { kind: "QR", content: directive.content, size: directive.size };
		case "BARCODE":
			return { kind: "BARCODE", content: directive.content, system: directive.system };
		case "PDF417":
			return { kind: "PDF417", content: directive.content, errorLevel: directive.errorLevel };
		default:
			return null;
	}
}
