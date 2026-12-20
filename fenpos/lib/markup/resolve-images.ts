import "server-only";
import { rasterFor, remoteImage, storedImageSize } from "@/lib/assets/asset-service";
import { BUNDLED_LOGO_NAME, bundledLogoRaster, bundledLogoSize, isBundledLogo } from "@/lib/assets/bundled-logo";
import { decodeImage, ditherToRaster, ImageDecodeError, type ImageRaster } from "@/lib/assets/dither";
import { type RemoteFetchSettings, readRemoteFetchSettings } from "@/lib/assets/fetch-remote";
import { ApiError } from "@/lib/errors";
import { IMAGE_LIMITS } from "@/lib/link/protocol";
import { dotWidth } from "@/lib/markup/blocks";
import type { Document, ImageSourceRef, Node, ParseOptions } from "@/lib/markup/document";
import { needsRaster, splitLines } from "@/lib/markup/flatten";
import { type ImageSource, printedWidthDots, type ResolvedImages } from "@/lib/markup/images";
import { parseDocument, type VariableContext } from "@/lib/markup/parser";
import { added } from "@/lib/markup/spacing";
import { SIDES } from "@/lib/markup/tags";
import { integerSetting } from "@/lib/settings/settings-service";

/**
 * The pre-pass that turns every `<image>` reference in a request into a size the compiler can
 * charge for, and into the dots that have to travel with the job.
 *
 * **This exists because measuring an image is asynchronous and compiling is not.** A stored asset's
 * dimensions are a database row and a URL image's are an HTTP response, while `parseLine` takes a
 * string and `compile` returns a job — neither can wait for anything. Making them async would push
 * `await` through every caller of a pipeline that is otherwise a pure function of its input, for
 * the sake of one directive. So the waiting is done here, once, before the compile starts, and the
 * answers reach it through `CompileSettings.images`.
 *
 * Dithering is here for exactly the same reason and is the second thing this pre-pass owns. A stored
 * asset printed at the paper's own width needs none: its dots reached the agent with the device
 * configuration, and the job names them. Everything else — a URL, or a stored asset at some other
 * printed width — has its raster produced here, because `ditherToRaster` is asynchronous too and the
 * compiler that must emit those dots is not.
 *
 * Run it **before** compiling and after the request's own limits have been checked, so an oversized
 * body is refused without this server fetching anything on its behalf.
 *
 * **A URL image is fetched while the job compiles.** That is the accepted cost of the live-URL
 * option — an unreachable host makes the print fail, and a slow one makes the request wait, up to
 * the configured `images.remoteFetchTimeoutMs` — and it is why stored assets are the documented
 * default. What is bounded here is how that cost grows: references are deduplicated, so a logo
 * repeated on every copy of a receipt is one fetch; they are resolved several at a time, so a receipt
 * naming a few hosts waits for the slowest rather than for the sum; never more than
 * {@link RESOLVE_WINDOW} at a time, so what one request can make this server hold is a constant
 * rather than a multiple of how many URLs it chose to name; and never more than
 * {@link maxRemoteReferences} of them at all, which is what turns the waiting into a number too.
 */

/**
 * How many images may be resolved at once.
 *
 * **This is a bound on what a single request can make this server do, and it is the reason the
 * parallelism above is safe.** Nothing bounds how many lines a request is written on, and even when
 * something did — 200 by default — resolving every reference together let one authenticated caller
 * open a socket per line, hold a buffer of up to `MAX_REMOTE_IMAGE_BYTES` for each before anything
 * was decoded, and pay a TLS handshake for each, since `pinnedTransport` deliberately pools no
 * connections. Six holds the same shape at a constant cost: at most six sockets and about twelve
 * megabytes in flight, whatever the receipt says.
 *
 * Six rather than one, because resolving in turn is what the parallelism was for: a receipt naming
 * three hosts should wait once, not three times. Six rather than sixty, because a receipt with more
 * than a handful of *distinct* images is already unusual — a logo repeated on every copy is one
 * entry — so the window is only reached by receipts that are pathological or hostile, and those are
 * exactly the ones that should be made to queue.
 *
 * The honest cost: a receipt naming many distinct *working* slow hosts now waits
 * `ceil(count / 6)` timeouts instead of one. A hostile receipt does not, because the first refusal
 * stops the rest — see {@link resolveImages} — so the tail belongs to receipts that are succeeding.
 *
 * Stored assets pass through the same window and are unaffected by it in any measurable way: they
 * are local reads of two integer columns, holding no socket and no buffer.
 */
export const RESOLVE_WINDOW = 6;

/**
 * How many distinct images one request may name by URL, read from the `images.maxRemoteReferences`
 * setting.
 *
 * **The window bounds what this server holds; this bounds how long it waits.** They are different
 * exposures and neither implies the other. With the window alone, a receipt naming enough URLs still
 * waits one remote fetch timeout per windowful — at the default line limit of 200 that is 34 windows,
 * over a minute of a request-handling slot held by one caller. Capping the references is what makes
 * that a number: at the default of twelve, at most `ceil(12 / 6) = 2` windows, so a bounded few
 * seconds, and a caller who writes a thirteenth URL is told so immediately instead of waiting to find
 * out.
 *
 * Twelve is the fallback, for three reasons. It is two whole windows, so the bound divides evenly and
 * raising it by six is visibly another window's wait. It is far above any real receipt — stored
 * assets are the default and URLs the escape hatch, and a repeated logo is one reference
 * after deduplication — so nothing legitimate meets it. And it is deliberately *above*
 * {@link RESOLVE_WINDOW} rather than equal to it: were the two the same, every permitted receipt
 * would fit in one window and there would be no observable difference between windowing and not,
 * which would quietly cost the concurrency bound its test.
 *
 * **An operator may set it to 0.** That is not an edge case of the limit — it is the limit turned
 * into a switch, and the one deliberate way to take outbound image fetching off an install entirely.
 * {@link requireWithinRemoteLimit} gives that case its own refusal, because "you may reference at
 * most 0 images" reads as a bug report, not as a security posture someone chose.
 *
 * **Remote references only.** A stored asset is a local read of two integer columns — no socket, no
 * buffer, no timeout to wait out — so counting them here would cap the thing this system asks people
 * to use in place of URLs.
 *
 * A wall-clock budget was the alternative and is worse. Bounding the wait honestly means cancelling
 * the fetches still in flight, which needs an `AbortController` threaded through every worker; a
 * budget that merely stops waiting leaves those fetches running, still holding sockets and still
 * burning CPU, after the caller has already been answered. That is a leak wearing the costume of a
 * limit. Refusing up front costs nothing and cannot leak.
 *
 * @returns the configured limit
 */
export async function maxRemoteReferences(): Promise<number> {
	return await integerSetting("images.maxRemoteReferences");
}

/**
 * Resolves every image a request refers to.
 *
 * @param data the receipt, exactly as the caller wrote it
 * @param columns the target device's width in printer columns, which decides both the paper width
 *        a stored raster was synced at and the dot widths the tags ask for
 * @param variables the values `{name}` may resolve to, or null when variables are switched off. An
 *        `<image>` reference can itself be a variable — `<image>{logo}</image>` names nothing at all
 *        until this has been substituted — so this pre-pass has to parse with the same context the
 *        compile will use, or the references it finds here are not the ones the compile actually
 *        meets. Passed straight to {@link collect}, which is the only place it is read.
 * @param rasterBudgetBytes the install's `limits.maxRasterMb`, in bytes. Read here only as an early
 *        stop: the compiler charges the finished job's rasters against the same budget, and this
 *        exists so a receipt asking for far more than it may have stops at the picture that crosses
 *        the line rather than decoding the rest of them first.
 * @param options the bounds to parse under, or the defaults. Must be the same install's limits the
 *        compile itself will parse with — see {@link collect} for why a narrower default here would
 *        leave this pre-pass silently resolving nothing.
 * @returns each reference in them, mapped to the image's own pixel dimensions and to any dots that
 *          must travel inside the job
 * @throws ApiError if the request names more remote URLs than {@link maxRemoteReferences} allows —
 *         or, when that setting is 0, if it names any at all — if its dots pass
 *         `rasterBudgetBytes`, if a reference names no stored image, or if a URL or a data URI
 *         cannot be fetched or read as one; for the last two the line and column it was written at
 *         travel in `details`
 */
export async function resolveImages(
	data: string,
	columns: number,
	variables: VariableContext | null,
	rasterBudgetBytes: number,
	options?: Partial<ParseOptions>,
): Promise<ResolvedImages> {
	const queue = [...collect(data, columns, variables, options)];
	await requireWithinRemoteLimit(queue);

	// Read once per request rather than once per remote reference: `fetchRemoteImage` needs three
	// settings, and without this every worker's `resolveRemote` call would read them again. Read
	// only when the receipt actually names a remote reference, for the same reason
	// `requireWithinRemoteLimit` reads `images.maxRemoteReferences` conditionally — most jobs name
	// none, and there is no reason for those to pay for a settings read that would go unused.
	const remoteSettings = queue.some(([reference]) => isRemote(reference)) ? await readRemoteFetchSettings() : undefined;

	const sized = new Map<string, ImageSource>();
	const budget: InlineBudget = { spent: 0, limit: rasterBudgetBytes };

	// A fixed set of workers sharing one queue, rather than one promise per reference: that is what
	// makes {@link RESOLVE_WINDOW} the number in flight rather than merely the number started.
	let refused = false;
	const workers = Array.from({ length: Math.min(RESOLVE_WINDOW, queue.length) }, async () => {
		for (let entry = queue.shift(); entry !== undefined && !refused; entry = queue.shift()) {
			const [reference, use] = entry;
			try {
				sized.set(reference, await resolveOne(reference, use, columns, budget, remoteSettings));
			} catch (thrown) {
				// The whole request is going to be refused for this, so the rest of the receipt is
				// work nobody will read. Stopping matters most for the case that matters most: a
				// receipt full of unreachable hosts costs one window of timeouts, not all of them.
				refused = true;
				throw thrown;
			}
		}
	});

	// Rejects with the first refusal, which is the one reported — first in time among the workers
	// running together, not necessarily first in the receipt. Any of them is a refusal of the whole
	// request and each names its own position, so which one arrives first changes the message and
	// nothing else. The others are still awaited here, so a worker that fails on its way out cannot
	// become an unhandled rejection.
	await Promise.all(workers);

	return sized;
}

/**
 * How an `<image>` opens, matched case-insensitively as the tag registry resolves it.
 *
 * A receipt with no such tag names no image reference at all, and is not parsed: parsing is not
 * free — a `<qr>` is encoded while it is measured — and most receipts name no image at all.
 */
const IMAGE_OPENING = /<image[\s>]/i;

/**
 * How one request uses one image.
 *
 * The widths are what makes this more than a line number. A raster is dithered for one printed
 * width, so a receipt writing `<image>logo</image>` and `<image width=50>logo</image>` needs two — while
 * still needing only one lookup or one fetch, because an image's own dimensions do not depend on how
 * wide it is printed. Held as a set so a logo repeated on every copy of a receipt is dithered once.
 */
interface ImageUse {
	/** The 1-based line the reference first appeared on, for naming it in a refusal. */
	line: number;
	/** The 1-based column of the tag that first wrote it, for the same reason. */
	column: number;
	/** Every distinct printed width, in dots, this request asks for. */
	widths: Set<number>;
	/**
	 * Whether a line the layout engine draws places this image.
	 *
	 * The dots of such a line are produced on this server, so an image on one has to be materialised
	 * here whatever width it prints at — including the paper's own, where a stored asset would
	 * otherwise be left to the raster the agent already holds.
	 */
	drawn: boolean;
	/**
	 * Whether a tag printing it on a line of its own trims its blank edges, which takes its dots
	 * here for the same reason a drawn line does: the raster the agent holds is the untrimmed one.
	 */
	trims: boolean;
	/**
	 * Whether a drawn line places it at its own size, which is what a tag with no width means there.
	 *
	 * See `ImageSource.natural` for why a drawn image is not a share of the paper.
	 */
	natural: boolean;
	/**
	 * Where the node's dots come from, as the tree already decided.
	 *
	 * Carried through so a later stage can decode an inline data URI's bytes from here rather than
	 * re-parsing `ref`, which for a data URI is the whole string this already holds decoded.
	 */
	source: ImageSourceRef;
}

/**
 * Finds every distinct image reference in a request, and where it was first written.
 *
 * Parses with the same parser the compile will use, so the references found here are exactly the
 * ones it will meet — including an `<image>` inside a scope that spans lines, which is why the tree
 * is walked rather than each line read on its own. A document that does not parse is skipped rather
 * than reported: the compile that follows raises that failure with a line and a column, which is a
 * better answer than anything this function could say — and until then a receipt with a broken tag
 * has caused no network traffic.
 *
 * A receipt with no image tag in it is not parsed at all. Parsing is not free — a `<qr>` is encoded
 * while it is measured — and without this every job would be parsed twice for the sake of a
 * directive most receipts do not use. The scan is deliberately cruder than the parser and errs
 * towards parsing: it costs a wasted parse when an `<image` turns out to be inside a QR payload,
 * and if it ever missed a real one the compile would fail loudly rather than print an image nothing
 * had charged for.
 *
 * Parses with `variables`, the same context the compile itself will use. `<image>{logo}</image>`
 * names no reference at all until `{logo}` has been substituted, so a scan that parsed without it
 * would collect the literal text `{logo}` — resolve nothing under the name the compile actually
 * needs — and the request would fail as an unknown image called `{logo}` instead of whatever `logo`
 * itself turns out to be.
 *
 * Parses with `options` too, and it has to be the install's own limits rather than this module's
 * defaults: `compile` parses with the install's `CompileLimits`, and a setting wider than the
 * default — `maxFontHeight` past 512, say — makes a document this pre-pass would otherwise refuse
 * to parse one the compile accepts. A silent, empty result from that mismatch is a receipt whose
 * images were never resolved, which fails later with "resolveImages must run first" instead of
 * naming the image that was never fetched.
 *
 * @param data the receipt
 * @param columns the target device's width in printer columns
 * @param variables the values `{name}` may resolve to, or null when variables are switched off
 * @param options the bounds to parse under, or the defaults
 * @returns each reference, mapped to how the request uses it
 */
function collect(
	data: string,
	columns: number,
	variables: VariableContext | null,
	options?: Partial<ParseOptions>,
): Map<string, ImageUse> {
	const references = new Map<string, ImageUse>();
	if (!IMAGE_OPENING.test(data)) {
		return references;
	}

	let document: Document;
	try {
		document = parseDocument(data, variables, options);
	} catch {
		// The compile reports it, with a line and a column this pre-pass has no better answer for.
		return references;
	}

	const visit = (nodes: Node[], drawn: boolean): void => {
		for (const node of nodes) {
			if (node.kind === "image") {
				let use = references.get(node.ref);
				if (!use) {
					use = {
						line: node.line,
						column: node.column,
						widths: new Set(),
						drawn: false,
						trims: false,
						natural: false,
						source: node.source,
					};
					references.set(node.ref, use);
				}
				use.drawn ||= drawn;
				const spacing = node.spacing;
				if (!drawn && spacing && SIDES.some((side) => (spacing[side] ?? 0) < 0)) {
					use.trims = true;
				}
				if (drawn && node.widthPercent === null) {
					// On a drawn line a tag with no width means the image's own size, not the paper's.
					use.natural = true;
				} else {
					// Null means the tag carried no width, which is the whole printable width. On a line of
					// its own the width is a share of what its side margins leave. On a drawn line those
					// margins are room beside it in the row instead.
					const inset = drawn ? 0 : added(spacing?.left) + added(spacing?.right);
					use.widths.add(printedWidthDots(node.widthPercent ?? 100, columns, inset));
				}
			} else if ("children" in node) {
				visit(node.children, drawn);
			}
		}
	};

	// Walked a line at a time rather than as one tree, because whether an image is placed by the
	// printer or drawn here is a property of the line it sits on — the same question `layOut` asks —
	// and it decides which rasters this pre-pass has to produce.
	for (const top of splitLines(document.nodes)) {
		visit(top.nodes, needsRaster(top.nodes));
	}

	return references;
}

/**
 * Whether a reference names somewhere to fetch from rather than something already stored.
 *
 * The test is the scheme separator rather than an `http(s)` prefix on purpose, so that `ftp://…` is
 * refused by the fetch guard — which can say that only http and https are fetched — instead of being
 * looked up as an asset nobody would ever have named that way. It also means a reference this
 * function calls remote is one the remote limit counts, even if the fetch will go on to reject it:
 * the limit is about how much of this work a request may ask for, not about how much succeeds.
 *
 * @param reference the text between the tags
 * @returns true when resolving it means going to the network
 */
function isRemote(reference: string): boolean {
	return reference.includes("://");
}

/**
 * Refuses a request naming more URLs than {@link maxRemoteReferences} allows.
 *
 * Runs before the workers start, which is the whole of its value: a limit enforced after the fetches
 * were away would report the problem while still causing it.
 *
 * The setting is read only when the receipt actually names a remote reference. Most jobs name none at
 * all, and there is no reason for those to pay for a settings read that can only ever pass.
 *
 * Raised as a request-level {@link ApiError} rather than a positioned `MarkupError`, because that is
 * what it is. The count is of *distinct* references across the whole receipt, so no single tag is at
 * fault — the one that crosses the line is merely the last one written, and pointing a column at it
 * would name an innocent tag. Same reasoning the compiler already applies to `text_too_large`, which
 * is also a whole-request refusal with no line to report.
 *
 * **Zero is a switch, not merely a small limit.** An operator may set `images.maxRemoteReferences` to
 * 0 to turn outbound image fetching off entirely — a security posture, not an edge case — so a
 * receipt naming even one URL is refused with a message saying URL images are switched off on this
 * install. "You may reference at most 0 images" would read as this server being broken rather than as
 * a choice someone made.
 *
 * @param references every reference the request names, deduplicated
 * @throws ApiError if too many of them are URLs, or if any of them is a URL while the limit is 0
 */
async function requireWithinRemoteLimit(references: readonly (readonly [string, ImageUse])[]): Promise<void> {
	const remote = references.filter(([reference]) => isRemote(reference)).length;
	if (remote === 0) {
		return;
	}

	const limit = await maxRemoteReferences();
	if (limit === 0) {
		throw new ApiError(
			"too_many_remote_images",
			"This install has switched off images fetched by URL. Store the image on the Assets tab and reference it by name instead.",
			{ limit: 0, seen: remote },
		);
	}
	if (remote > limit) {
		throw new ApiError(
			"too_many_remote_images",
			`A receipt may name at most ${limit} images by URL, and this one names ${remote}. Store them on the Assets tab and reference them by name instead.`,
			{ limit, seen: remote },
		);
	}
}

/**
 * Resolves one reference, whichever kind it is.
 *
 * @param reference the text between the tags
 * @param use where it was written and the widths the request prints it at
 * @param columns the target device's width in printer columns
 * @param remoteSettings pre-read remote-fetch settings, from `resolveImages`; only ever undefined
 *        when `reference` is not remote, since `resolveImages` reads them whenever the queue holds
 *        at least one remote reference
 * @returns the image's own pixel dimensions, and any dots that must travel inside the job
 * @throws ApiError carrying the position, so a caller can find the tag that failed
 */
async function resolveOne(
	reference: string,
	use: ImageUse,
	columns: number,
	budget: InlineBudget,
	remoteSettings: RemoteFetchSettings | undefined,
): Promise<ImageSource> {
	try {
		// Before every other route, because these bytes are not a reference at all: the document
		// carries them, so there is nothing to look up and nowhere to fetch from.
		if (use.source.kind === "data") {
			return await resolveData(reference, use.source.bytes, use, columns, budget);
		}
		if (isRemote(reference)) {
			return await resolveRemote(reference, use, columns, budget, remoteSettings);
		}
		// Before the asset lookup, and that order is the guarantee rather than a convenience. The
		// name is refused at creation, so no row should exist under it — but one committed before
		// the reservation existed still could, and if it were consulted first the test page would
		// quietly print somebody's picture instead of the application's logo.
		if (isBundledLogo(reference)) {
			return await resolveBundledLogo(use, columns, budget);
		}
		return await resolveStored(reference, use, columns, budget);
	} catch (thrown) {
		throw positioned(thrown, use);
	}
}

/**
 * Resolves the application's own logo, which is a file on this server rather than a row or a URL.
 *
 * **Its dots always travel with the job, at every width including the paper's own.** A stored asset
 * at the paper width answers with a REF because its dots were pushed to the agent with the device's
 * configuration; the logo's were not — the agent's copy came from its own jar, dithered whenever
 * that jar was built. A REF would therefore print *the agent's* logo while the preview showed the
 * panel's, and a panel and an agent updated at different times would differ with nothing on either
 * side to say so. Inline costs one raster in the frame and makes the paper show what was previewed.
 * The agent's bundle keeps its purpose: it is what `device.test` composes from, on the agent, with
 * no panel involved.
 *
 * @param use the widths the request prints it at, and whether a drawn line places it
 * @param columns the device's width in printer columns
 * @param budget what the request has spent of its raster budget
 * @returns the logo's own dimensions and a raster per width
 * @throws ApiError if a width is one the agent bundles nothing for, or the dots take the request
 *         past its raster budget
 */
async function resolveBundledLogo(use: ImageUse, columns: number, budget: InlineBudget): Promise<ImageSource> {
	const size = await bundledLogoSize();

	const inline = new Map<number, ImageRaster>();
	for (const width of use.widths) {
		const raster = await bundledLogoRaster(width);
		charge(BUNDLED_LOGO_NAME, raster, budget);
		inline.set(width, raster);
	}

	return {
		width: size.width,
		height: size.height,
		inline,
		...(use.natural ? { natural: await bundledLogoRaster(naturalWidth(size.width, columns)) } : {}),
	};
}

/**
 * How wide an image is drawn inside a line the layout engine lays out.
 *
 * Its own size, so a logo written beside a price prints as the logo rather than as a picture the
 * width of the paper — capped at the paper all the same, because nothing wider can be printed.
 *
 * @param sourceWidth the image's own width in pixels
 * @param columns the device's width in printer columns
 * @returns the width in dots to dither at
 */
function naturalWidth(sourceWidth: number, columns: number): number {
	return Math.max(1, Math.min(sourceWidth, dotWidth(columns)));
}

/**
 * Resolves an image the document carries as a data URI.
 *
 * Nothing is looked up and nothing is fetched: the bytes arrived with the receipt, so the only work
 * is decoding them — once to measure, and once per width the receipt prints them at. Bytes that will
 * not decode are the caller's mistake and are reported as one, at the tag that wrote them, which is
 * the whole reason the decode is wrapped rather than left to surface as a fault.
 *
 * @param reference the URI, which is also the key the compiler looks this up by
 * @param bytes the decoded base64 payload, as the tree already read it
 * @param use the widths the request prints it at, and whether a drawn line places it
 * @param columns the device's width in printer columns
 * @param budget what the request has spent of its raster budget
 * @returns the image's own dimensions and a raster per width
 * @throws ApiError if the bytes are not an image this pipeline prints, or the dots take the request
 *         past its raster budget
 */
async function resolveData(
	reference: string,
	bytes: Buffer,
	use: ImageUse,
	columns: number,
	budget: InlineBudget,
): Promise<ImageSource> {
	try {
		const decoded = await decodeImage(bytes);

		const inline = new Map<number, ImageRaster>();
		for (const width of use.widths) {
			const raster = await ditherToRaster(bytes, width);
			charge(reference, raster, budget);
			inline.set(width, raster);
		}

		return {
			width: decoded.width,
			height: decoded.height,
			inline,
			...(use.natural ? { natural: await ditherToRaster(bytes, naturalWidth(decoded.width, columns)) } : {}),
		};
	} catch (thrown) {
		if (!(thrown instanceof ImageDecodeError)) {
			throw thrown;
		}
		throw new ApiError("invalid_image_data", thrown.message, {}, { cause: thrown });
	}
}

/**
 * What one request has spent of its raster budget so far, and what that budget is.
 *
 * Mutable and shared across the workers, which is safe because they interleave rather than run in
 * parallel — one thread, so no two of them are ever between reading and writing this at once.
 */
interface InlineBudget {
	spent: number;
	/** The install's `limits.maxRasterMb`, in bytes. */
	limit: number;
}

/**
 * Charges a raster against the request's budget, refusing it if the job could not carry it.
 *
 * Charged as it is produced rather than totted up at the end, so a receipt asking for far too much
 * stops at the first image past the line instead of dithering the rest of them first. The compiler
 * charges the finished job's rasters against the same budget and raises the same code — this is the
 * early stop, not the decision.
 *
 * **Two limits, and both have to be checked here.** The request budget below is one of them; the
 * other is `IMAGE_LIMITS.maxRasterChars`, which bounds any *single* raster and which
 * `imageSourceSchema` and the agent's `FrameCodec.readRaster` both enforce. This function used to
 * check only the first, and the gap between them is real: a 576x1500 inline raster is inside a
 * megabyte-scale request budget and past the 128 KB per-raster cap, so it compiled, was recorded as
 * a job, and then failed serialisation with a `ZodError` — which `dispatch` did not recognise, so
 * the caller got a 500 and the job sat QUEUED forever. The sync path already checked each raster
 * against `assetRasterSchema` before adding it; the job path did not.
 *
 * Exported so a check of that first refusal can size its fixture from `IMAGE_LIMITS.maxRasterChars`
 * itself, by building the oversized raster directly. No image can reach it through this module: the
 * dots it takes to pass the cap are far more than the size gate lets a decodable picture claim, so a
 * fixture that went in as pixels would be testing that gate instead.
 *
 * @param reference the image, for the message
 * @param raster the dots just produced
 * @param budget what the request has spent so far, updated in place
 * @throws ApiError when this raster is larger than the wire will carry, or takes the request past
 *         its budget
 */
export function charge(reference: string, raster: ImageRaster, budget: InlineBudget): void {
	const chars = Math.ceil(raster.packed.length / 3) * 4;
	if (chars > IMAGE_LIMITS.maxRasterChars) {
		throw new ApiError(
			"image_too_large",
			`'${reference}' is ${raster.widthDots}x${raster.heightDots} dots, more than a single image may carry in a job. Print it smaller, or store it on the Assets tab and print it at the paper's full width so its dots travel with the printer's configuration instead.`,
			{ limit: IMAGE_LIMITS.maxRasterChars, chars },
		);
	}

	budget.spent += raster.packed.length;
	if (budget.spent > budget.limit) {
		throw new ApiError(
			"raster_budget_exceeded",
			`The dots this receipt has to send come to more than this device allows one job to carry. '${reference}' is ${raster.widthDots}x${raster.heightDots} dots; print it smaller, or store it on the Assets tab and print it at the paper's full width so its dots travel with the printer's configuration instead.`,
			{ limit: budget.limit, spent: budget.spent },
		);
	}
}

/**
 * Resolves a URL image, whose dots can never have been pre-synced.
 *
 * One fetch answers both questions. The bytes measure the image and then dither it at every width
 * the receipt prints it at, and are dropped as soon as that is done — an earlier version measured
 * from one fetch and left the pixels to a second, so printing a URL image went to the same host
 * twice.
 *
 * @param url the URL, exactly as it was written between the tags
 * @param use the widths the request prints it at, and whether a drawn line places it
 * @param columns the device's width in printer columns
 * @param budget what the request has spent of its raster budget
 * @param remoteSettings pre-read remote-fetch settings, from `resolveImages`
 * @returns the image's own dimensions and a raster per width
 * @throws ApiError if the fetch is refused, the bytes are not an image this pipeline prints, or the
 *         dots take the request past its raster budget
 */
async function resolveRemote(
	url: string,
	use: ImageUse,
	columns: number,
	budget: InlineBudget,
	remoteSettings: RemoteFetchSettings | undefined,
): Promise<ImageSource> {
	const fetched = await remoteImage(url, remoteSettings);

	const inline = new Map<number, ImageRaster>();
	for (const width of use.widths) {
		const raster = await ditherToRaster(fetched.bytes, width);
		charge(url, raster, budget);
		inline.set(width, raster);
	}

	return {
		width: fetched.width,
		height: fetched.height,
		inline,
		...(use.natural ? { natural: await ditherToRaster(fetched.bytes, naturalWidth(fetched.width, columns)) } : {}),
	};
}

/**
 * Resolves a stored asset, dithering only the widths the agent was not already sent.
 *
 * **The paper width is free and every other width is not.** A stored asset is dithered once per
 * paper width and pushed with the device configuration, so the common case — a logo at the full
 * width of the paper — needs nothing here beyond two integer columns. A tag asking for some other
 * width has no synced raster to name, and the alternative of shrinking one on the agent would
 * resample dots already reduced to black and white, so those dots are dithered here and ride in the
 * job like a URL's. That is the honest price of `<image width=50>`, and it is paid on the print path.
 *
 * A line the layout engine draws is the exception to that, and has to be: its dots are produced
 * here, so the raster the agent already holds is of no use to it however wide the image prints.
 *
 * @param name the asset's name, as written between the tags
 * @param use the widths the request prints it at, and whether a drawn line places it
 * @param columns the device's width in printer columns, which fixes the width that was synced
 * @param budget what the request has spent of its raster budget
 * @returns the image's stored dimensions and a raster for each width that must travel
 * @throws ApiError if no image of that name is stored, or the dots it needs take the request past
 *         its raster budget
 */
async function resolveStored(name: string, use: ImageUse, columns: number, budget: InlineBudget): Promise<ImageSource> {
	const stored = await storedImageSize(name);
	const synced = dotWidth(columns);

	const inline = new Map<number, ImageRaster>();
	for (const width of use.widths) {
		if (width !== synced || use.drawn || use.trims) {
			const raster = await rasterFor(name, width);
			charge(name, raster, budget);
			inline.set(width, raster);
		}
	}

	return {
		width: stored.width,
		height: stored.height,
		inline,
		...(use.natural ? { natural: await rasterFor(name, naturalWidth(stored.width, columns)) } : {}),
	};
}

/**
 * Adds the position to a refusal.
 *
 * The same thing the compiler's `translate` does for a positional parse failure, and for the same
 * reason: "there is no image called 'logo'" is a different message from "line 4 has no image called
 * 'logo'" to whoever has to fix the receipt. The column is the tag's own, which matters now that a
 * line may carry more than one of them.
 *
 * Anything that is not an `ApiError` is a fault on this side and is rethrown untouched, so it stays
 * a 500 and stays visible.
 *
 * @param thrown whatever the lookup raised
 * @param use where the reference was written
 * @returns the error to throw
 */
function positioned(thrown: unknown, use: ImageUse): unknown {
	if (!(thrown instanceof ApiError)) {
		return thrown;
	}
	return new ApiError(
		thrown.code,
		thrown.message,
		{ ...thrown.details, line: use.line, column: use.column },
		{ cause: thrown },
	);
}
