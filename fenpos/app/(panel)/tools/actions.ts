"use server";

import type { BlockRoom } from "@/app/(panel)/tools/paper-spacing";
import { listAssets, rasterFor } from "@/lib/assets/asset-service";
import { rasterToPngDataUrl } from "@/lib/assets/preview";
import { panelQuery } from "@/lib/auth/panel-action";
import { REFUSAL_MESSAGE } from "@/lib/auth/require-permission";
import { prisma } from "@/lib/db";
import type { Linefeed } from "@/lib/domain/enums";
import { ApiError } from "@/lib/errors";
import { submitJob } from "@/lib/jobs/dispatch";
import { compilePreviewWithContext, faultOf } from "@/lib/jobs/preview";
import { sendRawWrite } from "@/lib/link/commands";
import { logger } from "@/lib/logger";
import { dotWidth, LINE_PITCH_DOTS, type SymbolSpec, symbolSvg } from "@/lib/markup/blocks";
import { type CompileSettings, layOut, placeImage } from "@/lib/markup/compiler";
import type { Directive, Line as ModelLine } from "@/lib/markup/model";
import { type Placement, paperLines, placedLines } from "@/lib/markup/placement";
import { booleanSetting, integerSetting } from "@/lib/settings/settings-service";
import type { VariableKind } from "@/lib/variables/definition";
import { evaluateVariable, type Formatting, type PrintContext } from "@/lib/variables/evaluate";
import { PANEL_PRINT_CONTEXT, printedFormatting } from "@/lib/variables/formatting";
import { listVariables, type StoredVariable } from "@/lib/variables/variable-service";

/**
 * Server actions behind the Tools tab.
 *
 * Compiling happens here rather than in the browser, deliberately. A preview built from a second
 * implementation would agree with the real pipeline right up until it mattered, and the whole
 * value of a preview is that what it shows is what will print.
 */

/**
 * What every block on the paper carries, whichever kind it is.
 *
 * Both figures are measured server-side by the module that charged the line budget for them, so a
 * block on screen is the block that was paid for — at the height it was paid for, and at its true
 * share of the paper's width. The browser is given no measurements to make.
 */
interface DrawnBlock extends BlockRoom {
	/** Printed lines this block occupies, as charged against `maxOutputLines`, its feeds included. */
	heightLines: number;
	/** Its printed width as a share of the paper's own, where 1 is the full sheet. */
	widthFraction: number;
}

/**
 * One symbol as the paper preview draws it.
 *
 * Arrives already drawn as well as already measured. Both come from `lib/markup/blocks.ts`, which
 * is also what the compiler charged the line budget against. Encoding on this side keeps `bwip-js`,
 * which statically carries every symbology it supports, out of the panel's bundle.
 */
export interface PreviewSymbol extends DrawnBlock {
	kind: "SYMBOL";
	spec: SymbolSpec;
	/** The symbol itself, as an SVG document. */
	svg: string;
	/** Lines of paper the symbol itself covers, between the feeds above and below it. */
	inkedLines: number;
}

/**
 * One `<image>` as the paper preview draws it.
 *
 * **The dots, not the picture.** What travels is the finished 1-bit raster — the same one the agent
 * is sent for a stored image at the paper's own width, and the same one the job carries for anything
 * else — rendered as a PNG by `lib/assets/preview.ts`. A preview built from the stored file would
 * show an operator a smooth photograph that no thermal head can produce, which is the one thing a
 * preview may not do; and dithering in the browser would be a second answer to a question that
 * already has one, drifting from the printer's the first time either side changed.
 *
 * The PNG is inlined into the action's result and paid for on every compile. `lib/assets/preview.ts`
 * measured the fixture logo at 384 dots as 9,690 bytes, so of the order of thirteen kilobytes of
 * base64 for a real logo. What keeps that bounded is the debounce the preview already had for the
 * round trip: it is paid per compile, not per keystroke.
 */
export interface PreviewImage extends DrawnBlock {
	kind: "IMAGE";
	/** The reference as it was written between the tags: a stored image's name, or a URL. */
	ref: string;
	/** The dithered raster, as a `data:image/png;base64,…` URI. */
	png: string;
	/**
	 * Lines of paper the dots really cover, before the budget rounded them up to a whole one.
	 *
	 * Separate from {@link DrawnBlock.heightLines} because for an image the two routinely differ and
	 * the difference is visible: a logo 75 dots tall inks two and a half lines and is charged three,
	 * so drawing it at the charged height would stretch it by a fifth. The block occupies what it
	 * was charged; the picture inside it covers only what it inks.
	 */
	inkedLines: number;
}

/**
 * One line the server drew into a picture because the printer could not draw it itself — a
 * configured face, or an image placed beside text.
 *
 * **The PNG is the exact dots the printer receives.** It comes from `rasterToPngDataUrl` over the
 * same `ImageRaster` `toWireLine` sends as an `INLINE` image, not a second rendering of the markup
 * for the screen, so this can never show an operator a line that looks right here and wrong on
 * paper. `widthFraction` is always 1: a drawn line is canvassed at the paper's own width — see
 * `renderRasterLine` — never at a share of it the way an `<image>` tag may ask for.
 */
export interface PreviewRaster extends DrawnBlock {
	kind: "RASTER";
	/** The dots, as a `data:image/png;base64,…` URI. */
	png: string;
	/** Lines its dots really cover, before the budget rounded them up to a whole one. */
	inkedLines: number;
	widthFraction: 1;
}

/** One block printed on a line: a symbol, an image, or a line drawn because the printer could not. */
export type PreviewBlock = PreviewSymbol | PreviewImage | PreviewRaster;

/** One line as the paper preview renders it. */
export interface PreviewLine {
	spans: { text: string; bold: boolean; underline: number; invert: boolean; widthMult: number; heightMult: number }[];
	align: "LEFT" | "CENTER" | "RIGHT";
	/** Symbols and images printed on this line, drawn at the height they were charged. */
	blocks: PreviewBlock[];
	/** Directives that print nothing, drawn as a marker rather than as blank paper. */
	marker: string | null;
	/** The blank lines this line's `<feed>` leaves, which the sheet may draw one by one. */
	feedLines: number;
}

/** One thing wrong with the markup, worded and positioned as the API would report it. */
export interface PreviewError {
	code: string;
	message: string;
	/** The status the API would answer this with. */
	status: number;
	/** 1-based element, or null for a failure that belongs to the request rather than a line. */
	line: number | null;
	/** 1-based character within the element, or null when the failure has no position. */
	column: number | null;
}

/** What compiling produced: paper and its measurements, or everything wrong with it. */
export interface PreviewResult {
	lines: PreviewLine[] | null;
	columns: number;
	/** Empty when the markup compiles. Every element is checked, not only the first to fail. */
	errors: PreviewError[];
	/** Lines that will advance the paper, and the ceiling they are checked against. */
	outputLines: number;
	maxOutputLines: number;
	/** What will terminate each printed line. */
	linefeed: Linefeed;
}

/**
 * Compiles markup for a device and returns what it would print.
 *
 * @param deviceId the device whose width and codepage to compile against
 * @param source the markup, one element per line
 * @param linefeed what will terminate each line, or null to use the device's own setting
 * @returns the paper and its measurements, or everything wrong with it
 */
export async function preview(
	deviceId: string,
	source: string,
	linefeed: Linefeed | null = null,
): Promise<PreviewResult> {
	return panelQuery<PreviewResult>("tools:preview", () => compilePreviewFor(deviceId, source, linefeed), {
		refused: () => ({ ...BLANK_PREVIEW, errors: [previewFault(REFUSAL_MESSAGE, "insufficient_permission", 403)] }),
		// The body catches its own failures and reports them as `errors`, so anything arriving here is
		// something else entirely.
		failed: () => ({
			...BLANK_PREVIEW,
			errors: [previewFault("Something went wrong. Check the server log.", "internal_error", 500)],
		}),
	});
}

/** A preview that shows nothing, carrying only whatever went wrong. */
const BLANK_PREVIEW = { lines: null, columns: 0, outputLines: 0, maxOutputLines: 0, linefeed: "LF" as Linefeed };

/**
 * One entry for {@link PreviewResult}'s `errors`, for the two failures that never reach the
 * compiler.
 *
 * @param message what to show above the paper
 * @param code the contract code that best describes it
 * @param status the status that code maps to
 * @returns the fault to render
 */
function previewFault(message: string, code: string, status: number) {
	return { code, message, status, line: null, column: null };
}

/**
 * Compiles markup for a device and returns what it would print.
 *
 * Split out of the action so the gate wraps one function. Everything below is as it was.
 *
 * @param deviceId the device whose width and codepage to compile against
 * @param source the markup, one printed line per line of text
 * @param linefeed what will terminate each line, or null to use the device's own setting
 * @returns the paper and its measurements, or everything wrong with it
 */
async function compilePreviewFor(deviceId: string, source: string, linefeed: Linefeed | null): Promise<PreviewResult> {
	// The chosen ending goes through the body, exactly as Print sends it, so the footer reports
	// what a real request would resolve to rather than restating the device's setting. Omitted
	// when null, because absence is how the body asks for the device's own.
	const body = linefeed ? { data: source, linefeed } : { data: source };

	const { preview: compiled, request, settings, limits } = await compilePreviewWithContext(deviceId, body);
	if (
		compiled.errors.length > 0 ||
		compiled.lines === null ||
		request === null ||
		settings === null ||
		limits === null
	) {
		return { ...compiled, lines: null };
	}

	try {
		// `request` and `settings` are the exact ones `compilePreviewWithContext` compiled from — not
		// re-read. A second read would be a real gap, not just a wasted one: `resolveImages` fetches
		// `<image>` URLs over the network, so the window between one read and a second is bounded by
		// network latency rather than a database round trip. If the device's `columns` changed inside
		// that window, a re-parsed `request` could wrap to a different number of lines than
		// `compiled.lines` did, and the loop below zips the two arrays together by index — silently
		// pairing the wrong text with the wrong block, with no error at all. Reusing the one read
		// `compilePreviewWithContext` already did is what keeps that zip sound; see its doc comment.
		const laidOut = layOut(request, settings, limits);

		// One line at a time rather than `Promise.all`. Drawing an image can mean decoding and
		// dithering it, and `MAX_IMAGE_DIMENSION` bounds *one* decode — a receipt naming several
		// would otherwise hold that many bitmaps at once and the bound would mean nothing. The same
		// reasoning the Assets tab renders its cards in sequence for, and the preview is debounced.
		const lines: PreviewLine[] = [];
		for (const [index, line] of compiled.lines.entries()) {
			lines.push({
				// Widened deliberately: `CompiledLine.align` is typed `string` in the shared contract
				// (compilePreview's JSON-facing return type does not narrow it), but the compiler only
				// ever produces one of the three below, so this cast reflects a fact rather than
				// asserting one away.
				align: line.align as PreviewLine["align"],
				blocks: await blocksOf(laidOut[index], settings),
				marker: describe(laidOut[index]),
				feedLines: feedLinesOf(laidOut[index]),
				spans: line.spans,
			});
		}

		return {
			columns: compiled.columns,
			errors: [],
			outputLines: compiled.outputLines,
			maxOutputLines: compiled.maxOutputLines,
			linefeed: compiled.linefeed,
			lines,
		};
	} catch (error) {
		if (error instanceof ApiError) {
			return { ...BLANK_PREVIEW, errors: [faultOf(error)] };
		}

		logger.error("Preview failed", error);
		return {
			...BLANK_PREVIEW,
			errors: [previewFault("Something went wrong. Check the server log.", "internal_error", 500)],
		};
	}
}

/**
 * Describes the directives on a line that print nothing, or null when it has none.
 *
 * A cut, a feed and a drawer pulse leave no ink, so there is nothing for the preview to draw and a
 * marker is what says where they happen. A rule, the three symbols and an image are absent on
 * purpose: they do print, and the preview draws them as the paper they will become. An image was
 * the odd one out until it could be drawn — a marker in its place would now be a second description
 * of a line the preview already shows in full.
 *
 * @param line the laid-out line
 * @returns the marker text, or null when the line has nothing to mark
 */
function describe(line: ModelLine): string | null {
	const markers = line.directives.flatMap((directive) => {
		switch (directive.kind) {
			case "CUT":
				return [`cut (${directive.mode.toLowerCase()})`];
			case "FEED":
				return [`feed ${directive.lines}`];
			case "DRAWER":
				return [`drawer (pin ${directive.pin})`];
			default:
				return [];
		}
	});

	return markers.length === 0 ? null : markers.join(", ");
}

/**
 * Collects the blocks printed on a line, each drawn and sized as it will print.
 *
 * A symbol's size is read off the directive rather than measured again, and an image's comes from
 * `imageGeometry`, the function the compiler charged the budget with. Measuring either a second
 * time would produce the same numbers today and would be a second place for them to come from
 * tomorrow, which is exactly the drift the shared measurement exists to prevent.
 *
 * In order, though nothing can currently exercise it: a block takes its element alone, so a line
 * holds at most one of these beside a drawer pulse.
 *
 * @param line the laid-out line
 * @param settings the compile settings, carrying the paper width and what the pre-pass resolved
 * @returns its blocks, in the order they appear
 * @throws SymbolEncodeError if the encoder refuses content it has already measured, which would
 *         mean this module and the parser disagree about what a symbol is
 * @throws Error if an image reference was never resolved, which would mean the same of the pre-pass
 */
async function blocksOf(line: ModelLine, settings: CompileSettings): Promise<PreviewBlock[]> {
	const paperDots = dotWidth(settings.columns);
	const blocks: PreviewBlock[] = [];

	for (const directive of line.directives) {
		const measured = measuredSymbol(directive);
		if (measured !== null) {
			blocks.push({
				kind: "SYMBOL",
				spec: measured.spec,
				svg: symbolSvg(measured.spec),
				heightLines: measured.heightLines,
				inkedLines: measured.heightDots / LINE_PITCH_DOTS,
				widthFraction: measured.widthDots / paperDots,
				...roomOf(measured.heightDots, measured.placement, paperDots),
			});
		} else if (directive.kind === "IMAGE") {
			blocks.push(await drawnImage(directive, settings));
		} else if (directive.kind === "RASTER") {
			blocks.push({
				kind: "RASTER",
				png: await rasterToPngDataUrl(directive.raster),
				heightLines: directive.heightLines,
				inkedLines: directive.raster.heightDots / LINE_PITCH_DOTS,
				widthFraction: 1,
				...roomOf(directive.raster.heightDots, directive.placement, paperDots),
			});
		}
	}

	return blocks;
}

/**
 * Draws one image as the dots it will print, at the size the compiler charged for them.
 *
 * **Every raster here is one the print path produced or would produce.** A URL, and a stored image
 * at any width other than the paper's own, were dithered by the pre-pass and are already in
 * `settings.images` — the very rasters that will ride inside the job, so the preview cannot show
 * different dots from the ones that are sent. Everything left is a stored image at the paper's own
 * width, whose dots do not travel with the job because they went to the agent with its device
 * configuration; `rasterFor` is what produced those, and it is memoised by asset revision and width,
 * so asking it again here is a map lookup on any agent that has connected since.
 *
 * The width is taken from the dot geometry rather than from the preview's own scales. The sheet
 * measures across in columns and down in lines, and the two do not agree on what a dot is, so a
 * share of the paper's *width* is the only figure that answers "does this fit across my 32 columns".
 *
 * Its room comes from `placeImage`, which the compiler placed the image with, and a negative margin
 * has already trimmed the dots it hands back, so what is drawn is what is sent.
 *
 * @param directive the image, with the share of the paper it prints at and the room around it
 * @param settings the compile settings, carrying the paper width and what the pre-pass resolved
 * @returns the image as the preview draws it
 * @throws Error if the reference was never resolved, which the compile above would already have
 *         failed on: `resolveImages` must run first
 */
async function drawnImage(
	directive: Extract<Directive, { kind: "IMAGE" }>,
	settings: CompileSettings,
): Promise<PreviewImage> {
	const ref = directive.ref;
	if (!settings.images.has(ref)) {
		throw new Error(`The image '${ref}' was not resolved before previewing; resolveImages must run first`);
	}

	const placed = placeImage(directive, settings);
	const paperDots = dotWidth(settings.columns);
	const raster = placed.raster ?? (await rasterFor(ref, placed.widthDots));

	return {
		kind: "IMAGE",
		ref,
		png: await rasterToPngDataUrl(raster),
		heightLines: placedLines(placed.heightDots, placed.placement),
		// The raster's own height rather than the geometry's, though `images.test.ts` pins them to
		// each other against jimp's resize: if they ever came apart, drawing the dots that exist is
		// what would make it visible instead of quietly squashing them into what was charged.
		inkedLines: raster.heightDots / LINE_PITCH_DOTS,
		widthFraction: raster.widthDots / paperDots,
		...roomOf(placed.heightDots, placed.placement, paperDots),
	};
}

/**
 * The room around a block, as shares of the paper the preview can draw.
 *
 * @param heightDots the block's own height, between its feeds
 * @param placement the feeds and insets the compiler measured
 * @param paperDots the paper's printable width
 */
function roomOf(heightDots: number, placement: Placement, paperDots: number): BlockRoom {
	return {
		paperLines: paperLines(heightDots, placement),
		feedBeforeLines: placement.feedBefore / LINE_PITCH_DOTS,
		insetLeftFraction: placement.insetLeft / paperDots,
		insetRightFraction: placement.insetRight / paperDots,
	};
}

/**
 * The blank lines a line's feeds leave.
 *
 * @param line the laid-out line
 */
function feedLinesOf(line: ModelLine): number {
	return line.directives.reduce((sum, directive) => sum + (directive.kind === "FEED" ? directive.lines : 0), 0);
}

/**
 * Reads a directive as the symbol it prints and the size it was measured at, or null when it
 * prints no symbol.
 *
 * @param directive one of a line's directives
 * @returns what to draw and how big it is, or null
 */
function measuredSymbol(directive: Directive): (SymbolSize & { spec: SymbolSpec }) | null {
	switch (directive.kind) {
		case "QR":
			return { spec: { kind: "QR", content: directive.content, size: directive.size }, ...size(directive) };
		case "BARCODE":
			return { spec: { kind: "BARCODE", content: directive.content, system: directive.system }, ...size(directive) };
		case "PDF417":
			return {
				spec: { kind: "PDF417", content: directive.content, errorLevel: directive.errorLevel },
				...size(directive),
			};
		default:
			return null;
	}
}

interface SymbolSize {
	heightLines: number;
	heightDots: number;
	widthDots: number;
	placement: Placement;
}

/** The measured size a symbol directive carries, and the room around it. */
function size(directive: Extract<Directive, { kind: "QR" | "BARCODE" | "PDF417" }>): SymbolSize {
	return {
		heightLines: directive.heightLines,
		heightDots: directive.heightDots,
		widthDots: directive.widthDots,
		placement: directive.placement,
	};
}

/** The outcome of sending something to a printer. */
export interface SendResult {
	error: string | null;
	message: string | null;
}

/**
 * Prints the markup currently in the editor.
 *
 * Goes through the ordinary submission path, so it is recorded as a job like any other and the
 * preview is not a special case that could behave differently from a real print.
 *
 * @param deviceId the device to print on
 * @param source the markup, one element per line
 * @param linefeed what terminates each line, or null to use the device's own setting
 * @returns the job id, or why it could not be printed
 */
export async function printMarkup(
	deviceId: string,
	source: string,
	linefeed: Linefeed | null = null,
): Promise<SendResult> {
	return panelQuery<SendResult>(
		"tools:print",
		async () => {
			// Omitted rather than sent as null when the device's setting is wanted: the body accepts
			// exactly `data` and `linefeed`, and "absent" is how it says "whatever the device is set to".
			const job = await submitJob(deviceId, linefeed ? { data: source, linefeed } : { data: source });
			return { error: null, message: `Queued ${job.id}.` };
		},
		{
			refused: () => ({ error: REFUSAL_MESSAGE, message: null }),
			failed: (error) => {
				if (error instanceof ApiError) {
					return { error: error.message, message: null };
				}
				logger.error("Tools print failed", error);
				return { error: "Something went wrong. Check the server log.", message: null };
			},
			target: { kind: "device", id: deviceId },
			// The markup itself stays out: a receipt is business content, and the job row already
			// holds it under its own retention.
			detail: { elements: source.split("\n").length },
		},
	);
}

/**
 * Writes raw bytes to a printer.
 *
 * Gated on `tools:raw`, held by the acting account. A machine client reaches the same act through
 * `POST /api/v1/devices/{agent}/{device}/raw`, where it needs the API-key grant `devices:raw` *and*
 * the install's `link.allowRawApiWrites` switch, which ships off. Those are that route's gates; the
 * panel's is this permission.
 *
 * This used to be gated on merely holding a panel session, which was only as strong as "there is
 * only one account" — true while `setup.ts` was the sole place a user was created, and no longer a
 * thing to rest on now that accounts can be created and granted separately. `tools:raw` is the bar
 * that replaced it.
 *
 * @param deviceId the device to write to
 * @param bytes the bytes to write
 * @returns what the agent reported, or why it could not be sent
 */
export async function writeRaw(deviceId: string, bytes: number[]): Promise<SendResult> {
	return panelQuery<SendResult>(
		"tools:raw",
		async () => {
			const device = await prisma.device.findUnique({
				where: { id: deviceId },
				select: { name: true, agentId: true },
			});
			if (!device) {
				throw new ApiError("unknown_device", "That printer no longer exists.");
			}
			if (bytes.length === 0) {
				throw new ApiError("missing_field", "There are no bytes to send.");
			}

			// Counted before anything is allocated from it. The argument is a JSON array of numbers, so
			// a caller posting a few million of them costs two allocations — the array, then a base64
			// string of it — before the frame schema's own bound refuses the result. The same ceiling the
			// API's raw route enforces, checked in the same order: length first, work second.
			const cap = await integerSetting("link.maxRawWriteBytes");
			if (bytes.length > cap) {
				throw new ApiError(
					"body_too_large",
					`A raw write may carry at most ${cap} bytes; this one has ${bytes.length}.`,
				);
			}

			const encoded = Buffer.from(Uint8Array.from(bytes)).toString("base64");

			// Logged here as well as on the agent, and now recorded a third time in the audit chain.
			// Three records of the same act, on two machines, one of them tamper-evident.
			logger.warn("Raw write requested from the panel", {
				agentId: device.agentId,
				deviceName: device.name,
				byteCount: bytes.length,
			});

			const message = await sendRawWrite(device.agentId, device.name, encoded);
			return { error: null, message: message ?? "Sent." };
		},
		{
			refused: () => ({ error: REFUSAL_MESSAGE, message: null }),
			failed: (error) => {
				if (error instanceof ApiError) {
					return { error: error.message, message: null };
				}
				logger.error("Raw write failed", error);
				return { error: "Something went wrong. Check the server log.", message: null };
			},
			target: { kind: "device", id: deviceId },
			// How much went to that printer, and when — never the bytes. Raw ESC/POS bypasses every
			// content check this system applies, so the bytes are neither readable nor safe to keep in
			// a record with no delete path.
			detail: { byteCount: bytes.length },
		},
	);
}

/**
 * The width the image picker's thumbnails are dithered for, in printer dots.
 *
 * 32 columns, the narrower of the two widths a receipt printer usually has, for the same reason the
 * Assets tab picks it: an image that still reads at the narrow width reads at the wide one, so an
 * operator choosing between logos should see the version that survives least well. Small enough that
 * a library of them is a handful of kilobytes on the wire.
 */
const PICKER_DOTS = dotWidth(32);

/** One stored image, as the markup toolbar's picker shows it. */
export interface MarkupImage {
	name: string;
	width: number;
	height: number;
	/** A dithered PNG data URI, or null if this one could not be rendered. */
	preview: string | null;
}

/**
 * Lists the stored images, for the toolbar's `<image>` picker.
 *
 * Fetched when the picker opens rather than passed into the page, because the Tools tab is not about
 * images: dithering the whole library on every visit would charge every operator composing markup for
 * a dialog most of them will not open.
 *
 * **The thumbnails are dithered here, by the code the printer's raster comes from.** Showing the
 * smooth original would show a picture that will never exist on paper — a thermal head has one ink.
 * That is the same reasoning the Assets tab documents, including doing them one at a time: a decode
 * holds a full bitmap, and starting the library together would hold all of them at once.
 *
 * @returns every stored image, by name, with a preview where one could be rendered
 */
export async function listMarkupImages(): Promise<MarkupImage[]> {
	return panelQuery<MarkupImage[]>(
		"tools:list-images",
		async () => {
			// Images only: this picker writes an `<image>` tag, which a font would not resolve for.
			const assets = await listAssets("IMAGE");
			const images: MarkupImage[] = [];
			for (const asset of assets) {
				images.push({
					name: asset.name,
					// Nullable in the row for a font's sake, and every image has both.
					width: asset.width ?? 0,
					height: asset.height ?? 0,
					preview: await pickerPreview(asset.name),
				});
			}
			return images;
		},
		// An empty picker is the right answer to both: the toolbar renders nothing rather than an
		// error nobody can act on from inside a dropdown.
		{ refused: () => [], failed: () => [] },
	);
}

/**
 * Dithers one stored image for the picker.
 *
 * A failure is this server disagreeing with itself — the bytes decoded once already, on the way in —
 * so it is logged rather than shown to the operator, and the image still appears in the picker by
 * name. Losing a thumbnail should not cost someone the ability to reference the image.
 *
 * @param name the asset's name
 * @returns a PNG data URI, or null if it could not be rendered
 */
async function pickerPreview(name: string): Promise<string | null> {
	try {
		return await rasterToPngDataUrl(await rasterFor(name, PICKER_DOTS));
	} catch (error) {
		logger.error(`Could not render a picker preview of asset '${name}'`, error);
		return null;
	}
}

/** Shown in place of a value that cannot currently be computed. Never what actually prints. */
const UNRESOLVED = "—";

/** One defined variable, as the markup toolbar's `{name}` picker shows it. */
export interface MarkupVariable {
	name: string;
	kind: VariableKind;
	/**
	 * What it resolves to right now.
	 *
	 * {@link UNRESOLVED} while `variables.enabled` is off — a brace is ordinary text in that state,
	 * so a computed value here would promise a substitution that will not happen — and the same for
	 * a `DATETIME` row whose pattern `date-fns` can no longer read, which `evaluateVariable` reports
	 * by throwing rather than by returning text.
	 */
	resolves: string;
	description: string | null;
}

/**
 * Lists defined variables, for the toolbar's `{name}` picker.
 *
 * Modelled on `previewMoment` in `app/(panel)/variables/actions.ts` rather than on
 * `listMarkupImages` above: what is being computed here is one variable's current text, the same
 * job that action already does for a single `DATETIME` pattern, not a per-item side artefact like a
 * thumbnail. The synthetic context is `PANEL_PRINT_CONTEXT`, the one every panel surface shares — a
 * placeholder printer name rather than a real device, because composing markup on this tab has no
 * device chosen yet either.
 *
 * Each variable is evaluated on its own rather than through `resolveVariables`, so one row with an
 * unformattable pattern loses only its own column instead of the whole picker's.
 *
 * @returns every defined variable, each with what it currently resolves to
 */
export async function listMarkupVariables(): Promise<MarkupVariable[]> {
	return panelQuery<MarkupVariable[]>(
		"tools:list-variables",
		async () => {
			const variables = await listVariables();
			if (!(await booleanSetting("variables.enabled"))) {
				return variables.map((variable) => toMarkupVariable(variable, UNRESOLVED));
			}

			const formatting = await printedFormatting();

			return variables.map((variable) =>
				toMarkupVariable(variable, resolveOne(variable, formatting, PANEL_PRINT_CONTEXT)),
			);
		},
		{ refused: () => [], failed: () => [] },
	);
}

/**
 * Evaluates one variable for the picker, honestly reporting a value that cannot be computed rather
 * than throwing through it.
 *
 * @param variable the variable to evaluate
 * @param formatting the zone and locale a `DATETIME` renders in
 * @param context the synthetic print context the picker evaluates against
 * @returns the rendered text, or {@link UNRESOLVED} if `evaluateVariable` throws
 */
function resolveOne(variable: StoredVariable, formatting: Formatting, context: PrintContext): string {
	try {
		return evaluateVariable(variable, new Date(), context, formatting);
	} catch (error) {
		logger.error(`Could not resolve variable '${variable.name}' for the Tools picker`, error);
		return UNRESOLVED;
	}
}

function toMarkupVariable(variable: StoredVariable, resolves: string): MarkupVariable {
	return { name: variable.name, kind: variable.kind, resolves, description: variable.description };
}
