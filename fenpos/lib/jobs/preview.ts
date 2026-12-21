import "server-only";
import { prisma } from "@/lib/db";
import type { Codepage, Linefeed, UnsupportedPolicy } from "@/lib/domain/enums";
import { ApiError } from "@/lib/errors";
import { effectiveLimits } from "@/lib/jobs/limits";
import { type PreviewPicture, previewPictures } from "@/lib/jobs/preview-blocks";
import { logger } from "@/lib/logger";
import {
	type CompileLimits,
	type CompileSettings,
	collectDocumentErrors,
	compile,
	countTextLines,
	type DeviceSettings,
	layOut,
	type PrintRequest,
	rasterBytesOf,
	readRequest,
	requireDocumentWithinLimits,
} from "@/lib/markup/compiler";
import type { Line } from "@/lib/markup/model";
import type { VariableContext } from "@/lib/markup/parser";
import { resolveFonts } from "@/lib/markup/resolve-fonts";
import { resolveImages } from "@/lib/markup/resolve-images";
import { resolveVariables } from "@/lib/markup/resolve-variables";
import { globalLimits, integerSetting } from "@/lib/settings/settings-service";
import { printContextFor } from "@/lib/variables/formatting";

/**
 * Compiling a receipt without printing it.
 *
 * **The same path a print takes, stopped one step short of the wire.** That is the whole value of a
 * preview: `readRequest`, variable resolution, the line checks, image resolution and `compile` all
 * run exactly as they do for a real submission, so what comes back is what the printer would produce
 * rather than an approximation of it. A preview built from a second, simpler code path would agree
 * with the printer right up until the day it mattered.
 *
 * Lifted out of the Tools tab's server action, where it was reachable only from a browser session.
 * The panel keeps its presentation layer — a symbol's measured height, the block markers it draws —
 * on top of what this returns; none of that is anything an API caller can use.
 *
 * Nothing here writes. There is no job row, no agent, and no paper: a caller may compile as often as
 * they like and the only cost is this process's own.
 */

/** One thing wrong with a receipt, positioned where a caller can find it. */
export interface PreviewFault {
	code: string;
	message: string;
	/** The status the print endpoint would answer this with. */
	status: number;
	/** 1-based line of the document, or null for a failure that belongs to the request rather than a line. */
	line: number | null;
	/** 1-based column within that line, or null when the failure has no position. */
	column: number | null;
}

/** One compiled line, as the printer would lay it out. */
export interface CompiledLine {
	align: string;
	/**
	 * `underline` is 0 for none and 1 or 2 for the two ESC/POS weights, not a boolean; it is
	 * carried through unchanged from the wire span the job was built from.
	 */
	spans: { text: string; bold: boolean; underline: number; invert: boolean; widthMult: number; heightMult: number }[];
}

/** One compiled line with what it prints besides text, as the public endpoint reports it. */
export interface PicturedLine extends CompiledLine {
	/** Symbols, images and drawn lines, already drawn. Empty for a line of text. */
	pictures: PreviewPicture[];
}

/** What compiling produced: paper and its measurements, or everything wrong with it. */
export interface CompiledPreview {
	columns: number;
	/** Lines that will advance the paper, and the ceiling they are checked against. */
	outputLines: number;
	maxOutputLines: number;
	linefeed: Linefeed;
	/** Null when the receipt did not compile. */
	lines: CompiledLine[] | null;
	/** Empty when it did. Every fault is checked, not only the first to fail. */
	errors: PreviewFault[];
	/**
	 * Bytes of dots a line the printer could not draw for itself sends as a picture, summed exactly
	 * as `requireRasterBudget` sums them. Zero for a receipt that draws nothing this way.
	 */
	rasterBytes: number;
	/** Printed lines charged to a `RASTER` directive — a configured face, or an image beside text. */
	rasterLines: number;
}

/** A {@link CompiledPreview} whose lines carry their pictures. */
export interface PicturedPreview extends CompiledPreview {
	lines: PicturedLine[] | null;
}

/**
 * What {@link compilePreviewWithContext} returns: the compiled preview, plus the exact inputs it was
 * compiled from.
 *
 * `request` and `settings` are populated the moment each is produced — `request` as soon as
 * `readRequest` succeeds, `settings` as soon as `resolveFonts` and `resolveImages` both do — and stay
 * null before that, so a caller can tell how far the compile got even when `preview.errors` is
 * non-empty. `settings` is discarded again if the document itself turns out to have a fault, so both
 * are present together with `preview.lines` only on a clean compile.
 */
export interface PreviewWithContext {
	/** What an API caller receives: see {@link compilePreview}. */
	preview: CompiledPreview;
	/** The validated request `preview` was compiled from, or null if it never parsed. */
	request: PrintRequest | null;
	/** The resolved settings `preview` was compiled from, or null if resolution never completed. */
	settings: CompileSettings | null;
	/** The limits `preview` was compiled under, or null if the device was never read. */
	limits: CompileLimits | null;
	/** The lines `preview.lines` was made from, one for one, or null unless it compiled. */
	laidOut: Line[] | null;
}

/**
 * Compiles a print body against a device and reports what it would print, alongside the exact
 * `request` and `settings` the compile used.
 *
 * **Why this exists rather than just {@link compilePreview}.** The Tools panel draws a presentation
 * layer — a symbol's measured height, a directive's marker — on top of the same lines this compiled,
 * by running `layOut` over `request` and `settings` a second time and zipping the result with
 * `preview.lines` by index. That zip is only sound when both arrays came from the same `request` and
 * `settings`. Re-deriving them with a second `readRequest`/`resolveImages` call would not be merely
 * wasteful: `resolveImages` fetches `<image>` URLs over the network, so the gap between the first
 * read and a second is bounded by network latency rather than a database round trip — seconds, not
 * milliseconds. If the device's `columns` changed in that window, the re-read `request` could wrap to
 * a different number of lines than `preview.lines` did, and the index-zip would silently pair the
 * wrong text with the wrong block on screen — no error, just a wrong render. Handing back the one
 * `request` and `settings` this compile actually used is what closes that window, rather than merely
 * shrinking it.
 *
 * `compilePreview` is implemented in terms of this function, so there remains exactly one compile
 * path; it is the public half, because an API caller serialises {@link CompiledPreview} straight to
 * JSON and must not have `request`/`settings` leak into that response.
 *
 * @param deviceId the device whose width and codepage to compile against
 * @param body the print request body, in exactly the shape `POST /print` accepts
 * @param apiKeyName the name of the key asking, or null when the panel is. See {@link compilePreview}
 *        for why this is a parameter rather than a constant
 * @returns the compiled preview, plus the request and settings it was compiled from
 */
export async function compilePreviewWithContext(
	deviceId: string,
	body: unknown,
	apiKeyName: string | null = null,
): Promise<PreviewWithContext> {
	try {
		const device = await prisma.device.findUnique({
			where: { id: deviceId },
			include: { agent: { select: { name: true, hostname: true, platform: true, agentVersion: true } } },
		});
		if (!device) {
			throw new ApiError("unknown_device", "That printer no longer exists.");
		}

		const deviceSettings: DeviceSettings = {
			columns: device.columns,
			codepage: device.codepage as Codepage,
			onUnsupported: device.onUnsupported as UnsupportedPolicy,
			defaultWrap: device.defaultWrap,
			defaultLinefeed: device.defaultLinefeed as Linefeed,
		};

		const installed = await globalLimits();
		const limits: CompileLimits = effectiveLimits(device, installed);

		// Everything reported about a failure, minus the failures themselves. Built fresh at each
		// early return so the measurements are always present and honest, and takes the linefeed
		// that is actually known at that point: the device's own default before the body has been
		// validated, and the request's resolved choice from the moment `readRequest` has confirmed
		// it — which may be the caller's own override, exactly as a successful compile reports it.
		const measured = (linefeed: Linefeed) =>
			({
				lines: null,
				columns: device.columns,
				outputLines: 0,
				maxOutputLines: limits.maxOutputLines,
				linefeed,
				rasterBytes: 0,
				rasterLines: 0,
			}) as const;

		const maxVariableValueChars = await integerSetting("variables.maxValueChars");

		// Request-level validation first, and on its own: it fails for the body as a whole — too many
		// lines, too many characters — which is one problem, not one per line. The body's own
		// linefeed choice, if any, has not been validated yet at this point, so there is nothing sound
		// to report beyond the device's default.
		let request: PrintRequest;
		try {
			request = readRequest(body, deviceSettings, maxVariableValueChars);
		} catch (error) {
			return {
				preview: { ...measured(deviceSettings.defaultLinefeed), errors: [faultOf(error)] },
				request: null,
				settings: null,
				limits,
				laidOut: null,
			};
		}

		// Resolved before the document errors, even though it is a database read and they are not:
		// `collectDocumentErrors` parses the document, and `unknown_variable` is one of the errors it
		// has to be able to report. It also has to run before fonts and images are resolved below,
		// since `<image>{logo}</image>` names nothing at all until a variable inside it has been
		// substituted.
		//
		// `apiKeyName` comes from the caller and is not hardcoded, because it is the one fact in this
		// context that differs between the two callers and this file's whole claim is that it does
		// not differ from a print. A key previewing through `POST /api/v1/preview` passes its own
		// name, exactly as `submitJob` looks one up; the Tools page passes null, because a receipt
		// composed in the panel genuinely was not submitted by a key. Hardcoding null here made a
		// receipt using an `API_KEY_NAME` variable preview blank and print the key's name — and since
		// the substituted span is then a different length, the wrapping and the reported
		// `outputLines` could differ too, which is the approximation this function exists not to be.
		let variables: VariableContext | null;
		try {
			variables = await resolveVariables({
				deviceId: device.id,
				context: await printContextFor(device, apiKeyName),
				supplied: request.variables,
			});
		} catch (error) {
			return {
				preview: { ...measured(request.linefeed), errors: [faultOf(error)] },
				request,
				settings: null,
				limits,
				laidOut: null,
			};
		}

		// Charged as soon as `variables` is known, and before anything below reaches outside this
		// server — exactly where `dispatch.ts` charges it, right after its own `resolveVariables` —
		// so a line or a receipt over its character limit has no business making this server fetch a
		// URL or load a font. Stays quiet about a parse failure of its own: that is `collectDocumentErrors`'s
		// to raise below, once fonts and images are in hand to check a drawn line's faults too.
		try {
			requireDocumentWithinLimits(request, variables, limits);
		} catch (error) {
			return {
				preview: { ...measured(request.linefeed), errors: [faultOf(error)] },
				request,
				settings: null,
				limits,
				laidOut: null,
			};
		}

		// Resolved before the document's remaining errors now, and that trades one property for
		// another. A drawn line's faults — a face missing a glyph, a block sitting where text was
		// expected — can only be found by laying it out for real, which needs the same faces and
		// rasters `compile` itself uses; collecting them alongside every other line's faults is what
		// this buys. The character limits above are what keep this bounded: a receipt over them is
		// refused before either resolves, exactly as `requireDocumentWithinLimits`'s own doc comment
		// promises, so what is left to pay for unnecessarily is narrower than it looks — only a
		// document within its character limits but wrong some other way now pays for images it did
		// not need to; one that fails to parse at all pays for neither, since `resolveFonts` and
		// `resolveImages` both tolerate a parse failure by returning nothing rather than throwing.
		let settings: CompileSettings;
		try {
			settings = {
				...deviceSettings,
				variables,
				fonts: await resolveFonts(request.data, variables, limits),
				images: await resolveImages(request.data, deviceSettings.columns, variables, limits.maxRasterBytes, limits),
			};
		} catch (error) {
			return {
				preview: { ...measured(request.linefeed), errors: [faultOf(error)] },
				request,
				settings: null,
				limits,
				laidOut: null,
			};
		}

		const documentErrors = collectDocumentErrors(request, settings, variables, limits);
		if (documentErrors.length > 0) {
			return {
				preview: { ...measured(request.linefeed), errors: documentErrors.map(faultOf) },
				request,
				// Discarded rather than handed back: a document the receipt itself is wrong about is
				// one this function has never surfaced settings for, and nothing downstream needs them
				// once `preview.errors` is non-empty.
				settings: null,
				limits,
				laidOut: null,
			};
		}

		const laidOut = layOut(request, settings, limits);
		const job = compile("preview", device.name, request, limits, settings);

		return {
			preview: {
				columns: device.columns,
				errors: [],
				outputLines: countTextLines(laidOut, settings),
				maxOutputLines: limits.maxOutputLines,
				linefeed: request.linefeed,
				lines: job.lines.map((line) => ({
					align: line.align,
					spans: line.spans.map((span) => ({
						text: span.text,
						bold: span.bold,
						underline: span.underline,
						invert: span.invert,
						widthMult: span.widthMult,
						heightMult: span.heightMult,
					})),
				})),
				rasterBytes: rasterBytesOf(job.lines),
				// The wire cannot say which of its `INLINE` pictures came from a `RASTER` directive and
				// which from an `<image>` tag — `toWireLine` collapses both to the same shape — so this
				// is read off the lines `layOut` produced, before that happens.
				rasterLines: laidOut.reduce(
					(total, line) =>
						total +
						line.directives.reduce(
							(sum, directive) => sum + (directive.kind === "RASTER" ? directive.heightLines : 0),
							0,
						),
					0,
				),
			},
			request,
			settings,
			limits,
			laidOut,
		};
	} catch (error) {
		const blank = {
			lines: null,
			columns: 0,
			outputLines: 0,
			maxOutputLines: 0,
			linefeed: "LF" as Linefeed,
			rasterBytes: 0,
			rasterLines: 0,
		};

		if (error instanceof ApiError) {
			return {
				preview: { ...blank, errors: [faultOf(error)] },
				request: null,
				settings: null,
				limits: null,
				laidOut: null,
			};
		}

		logger.error("Preview failed", error);
		return {
			preview: { ...blank, errors: [INTERNAL_FAULT] },
			request: null,
			settings: null,
			limits: null,
			laidOut: null,
		};
	}
}

/** What a preview reports for a failure on this side, whose cause is in the server log. */
const INTERNAL_FAULT: PreviewFault = {
	code: "internal_error",
	message: "Something went wrong. Check the server log.",
	status: 500,
	line: null,
	column: null,
};

/**
 * Compiles a print body against a device and reports what it would print.
 *
 * The public half of {@link compilePreviewWithContext} — the same compile, minus the `request` and
 * `settings` an API caller has no use for and must not see leak into its JSON response, and plus the
 * pictures of everything that is not text. Those are the dots the printer receives, or the symbol it
 * is told to draw, so a caller can show the whole receipt without a second renderer.
 *
 * **Pass the key's name whenever a key is asking.** A `CONTEXT` variable with source `API_KEY_NAME`
 * substitutes it, and `submitJob` supplies the real name on the print path, so a preview that left
 * it null would answer a question about a receipt nobody is going to print. Defaulted to null rather
 * than made required so the panel's Tools preview — which no key submitted — says so by saying
 * nothing.
 *
 * @param deviceId the device whose width and codepage to compile against
 * @param body the print request body, in exactly the shape `POST /print` accepts
 * @param apiKeyName the name of the key asking, or null when the panel is
 * @returns the compiled lines and their measurements, or everything wrong with the body
 */
export async function compilePreview(
	deviceId: string,
	body: unknown,
	apiKeyName: string | null = null,
): Promise<PicturedPreview> {
	const { preview, settings, laidOut } = await compilePreviewWithContext(deviceId, body, apiKeyName);
	if (preview.lines === null || settings === null || laidOut === null) {
		return { ...preview, lines: null };
	}

	try {
		// One line at a time rather than `Promise.all`, as the panel does and for its reason: drawing
		// an image can hold a whole decoded bitmap, and a receipt may name several.
		const lines: PicturedLine[] = [];
		for (const [index, line] of preview.lines.entries()) {
			lines.push({ ...line, pictures: await previewPictures(laidOut[index], settings) });
		}
		return { ...preview, lines };
	} catch (error) {
		if (error instanceof ApiError) {
			return { ...preview, lines: null, errors: [faultOf(error)] };
		}
		logger.error("Preview failed", error);
		return { ...preview, lines: null, errors: [INTERNAL_FAULT] };
	}
}

/**
 * Flattens an API error into the shape a preview reports.
 *
 * Position comes from `details`, which is untyped by design — different codes carry different
 * facts — so each field is read defensively and falls back to "no position" rather than to a
 * number that would point somewhere wrong.
 *
 * @param error the failure, expected to be an {@link ApiError}
 * @returns the error as a preview reports it
 */
export function faultOf(error: unknown): PreviewFault {
	if (!(error instanceof ApiError)) {
		throw error;
	}

	return {
		code: error.code,
		message: error.message,
		status: error.status,
		line: typeof error.details.line === "number" ? error.details.line : null,
		column: typeof error.details.column === "number" ? error.details.column : null,
	};
}
