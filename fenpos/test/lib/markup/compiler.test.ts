import { describe, expect, it } from "vitest";
import { ApiError } from "@/lib/errors";
import { compiledJobSchema, IMAGE_LIMITS, rasterBytes } from "@/lib/link/protocol";
import { dotWidth, pdf417Columns, symbolGeometry } from "@/lib/markup/blocks";
import {
	type CompileLimits,
	type CompileSettings,
	collectDocumentErrors,
	compile,
	countOutputLines,
	countTextLines,
	layOut,
	type PrintRequest,
	readRequest,
	requireRasterFitsTheWire,
} from "@/lib/markup/compiler";
import type { ResolvedImages } from "@/lib/markup/images";
import { Canvas } from "@/lib/raster/canvas";
import { bundledFace } from "@/lib/raster/fonts";
import { DEFAULT_LIMITS } from "@/lib/settings/settings-service";

/** The value-length cap `readRequest` enforces on a supplied `variables` field. Not itself under test here. */
const MAX_VARIABLE_VALUE_CHARS = 200;

/**
 * Runs something expected to be refused and returns the error it raised.
 *
 * @param run the call under test
 * @returns the error, having asserted it is an `ApiError`
 */
function refusal(run: () => unknown): ApiError {
	try {
		run();
	} catch (thrown) {
		if (thrown instanceof ApiError) {
			return thrown;
		}
		throw thrown;
	}
	throw new Error("expected the call to be refused");
}

/**
 * One stored image as the pre-pass would hand it over, on 42 columns of paper.
 *
 * No entry in `inline`, which is what a stored asset printed at the paper's own width looks like:
 * its dots reached the agent with the device's configuration, so the job names them rather than
 * carrying them. `natural`, the 40x20 the source itself is, is only present when asked for: it is
 * what a drawn line needs to place the image beside text, and a fixture for a native `<image>` tag
 * has no business claiming a resolve it never ran.
 *
 * @param name the reference the receipt writes
 * @param options.natural whether to also resolve the image at its own size, as a drawn line needs
 * @returns the resolved images a compile can be handed
 */
function imagesFor(name: string, options?: { natural?: boolean }): ResolvedImages {
	const natural = { widthDots: 40, heightDots: 20, packed: Buffer.alloc(rasterBytes(40, 20), 0xff) };
	return new Map([[name, { width: 40, height: 20, inline: new Map(), ...(options?.natural ? { natural } : {}) }]]);
}

/**
 * Behavioural tests for the compile pipeline.
 *
 * Translated case for case from `PrintCompilerTest.java`, with the device fixture kept identical
 * — ten columns, CP858, five lines, twenty characters per line — so the expected outcomes carry
 * over unchanged. The limits are small on purpose: they can be exceeded by a short literal that
 * a reader can check by eye.
 */
describe("compile pipeline", () => {
	const settings: CompileSettings = {
		columns: 10,
		codepage: "CP858",
		onUnsupported: "REJECT",
		defaultWrap: true,
		defaultLinefeed: "LF",
		images: new Map(),
		fonts: new Map(),
		variables: null,
	};

	const limits: CompileLimits = {
		...DEFAULT_LIMITS,
		maxLineChars: 20,
		maxTotalChars: 50,
		maxOutputLines: 3,
	};

	/** Runs a body through both stages, as a request handler does. */
	const run = (body: unknown) => {
		const request = readRequest(body, settings, MAX_VARIABLE_VALUE_CHARS);
		return compile("job-1", "kitchen", request, limits, settings);
	};

	/** Runs a body and returns the error, failing the test if it was accepted. */
	const error = (body: unknown): ApiError => {
		try {
			run(body);
		} catch (thrown) {
			if (thrown instanceof ApiError) {
				return thrown;
			}
			throw thrown;
		}
		throw new Error("expected the request to be refused");
	};

	it("compiles a valid request into a job", () => {
		const job = run({ data: "Tea 2.50\n<bold>Total</bold>" });

		expect(job.lines).toHaveLength(2);
		expect(job.device).toBe("kitchen");
		expect(job.jobId).toBe("job-1");
		// Validated against the wire schema, because the agent parses against it: anything it
		// would reject must fail here rather than at the printer.
		expect(compiledJobSchema.safeParse(job).success).toBe(true);
	});

	// -----------------------------------------------------------------------
	// Request shape
	// -----------------------------------------------------------------------

	it("rejects a body that is not an object", () => {
		expect(error([1, 2, 3]).code).toBe("invalid_json");
		expect(error("a string").code).toBe("invalid_json");
		expect(error(null).code).toBe("invalid_json");
	});

	it("rejects a missing data field", () => {
		expect(error({}).code).toBe("missing_field");
	});

	it("rejects an unknown linefeed", () => {
		expect(error({ data: "x", linefeed: "CR" }).code).toBe("invalid_linefeed");
	});

	// -----------------------------------------------------------------------
	// Limits
	// -----------------------------------------------------------------------

	it("refuses nothing for the number of lines a receipt is written on", () => {
		// The same content on half as many lines wraps back to the same paper, so a cap on lines of
		// `data` refused one spelling of a receipt and accepted another that prints identically. What
		// a receipt costs is bounded by the characters it carries and the lines it prints.
		const roomy: CompileLimits = { ...limits, maxTotalChars: 1000, maxOutputLines: 60 };
		const data = Array.from({ length: 50 }, () => "x").join("\n");

		expect(layOut(readRequest({ data }, settings, MAX_VARIABLE_VALUE_CHARS), settings, roomy)).toHaveLength(50);
	});

	it("rejects a line longer than the limit, naming it", () => {
		const thrown = refusal(() =>
			layOut(readRequest({ data: `ok\n${"a".repeat(21)}` }, settings, MAX_VARIABLE_VALUE_CHARS), settings, limits),
		);

		expect(thrown.code).toBe("line_too_long");
		expect(thrown.details.line).toBe(2);
	});

	it("rejects total text larger than the limit", () => {
		const data = Array.from({ length: 3 }, () => "a".repeat(20)).join("\n");
		const thrown = refusal(() => layOut(readRequest({ data }, settings, MAX_VARIABLE_VALUE_CHARS), settings, limits));

		expect(thrown.code).toBe("text_too_large");
	});

	it("rejects too many lines after wrapping", () => {
		// Each line is within every input limit, but wraps to two lines at width 10, so only
		// the post-wrap count can catch this. Checking the submitted count alone would let a
		// short request produce an unbounded receipt.
		expect(error({ data: "ab ab ab ab\ncd cd cd cd" }).code).toBe("too_many_output_lines");
	});

	// -----------------------------------------------------------------------
	// Content
	// -----------------------------------------------------------------------

	it("reports a markup error with its line and column", () => {
		const thrown = error({ data: "ok\na <blink>b</blink>" });

		expect(thrown.code).toBe("unknown_tag");
		expect(thrown.details.line).toBe(2);
		expect(thrown.details.column).toBe(3);
	});

	it("reports an unsupported character with everything needed to fix it", () => {
		const thrown = error({ data: "ok\nHello 😎" });

		expect(thrown.code).toBe("unsupported_character");
		expect(thrown.details.line).toBe(2);
		expect(thrown.details.column).toBe(7);
		expect(thrown.details.character).toBe("😎");
		expect(thrown.details.codepage).toBe("CP858");
	});

	it("reports a control character with its position", () => {
		const thrown = error({ data: "a\tb" });

		expect(thrown.code).toBe("control_character");
		expect(thrown.details.line).toBe(1);
		expect(thrown.details.column).toBe(2);
	});

	// -----------------------------------------------------------------------
	// Wrapping and defaults
	// -----------------------------------------------------------------------

	it("wraps by default according to the device width", () => {
		const job = run({ data: "ab ".repeat(4) });

		expect(job.lines, "11 columns of text should wrap at width 10").toHaveLength(2);
	});

	it("takes the linefeed from the device when the request omits it", () => {
		expect(run({ data: "x" }).linefeed).toBe("LF");
	});

	it("takes the linefeed from the request when it supplies one", () => {
		expect(run({ data: "x", linefeed: "CRLF" }).linefeed).toBe("CRLF");
	});

	// -----------------------------------------------------------------------
	// Output shape
	// -----------------------------------------------------------------------

	it("expands a rule to the device width, since only the server knows it", () => {
		const job = run({ data: "<hr>" });

		expect(job.lines[0].spans[0].text).toBe("-".repeat(10));
		// The agent never has to know what a rule is: what crosses the link is always text.
		expect(job.lines[0].directives).toHaveLength(0);
	});

	it("carries cut and feed directives through to the wire", () => {
		const job = run({ data: "done<feed lines=2>\n<cut mode=partial>" });

		expect(job.lines[0].directives).toEqual([{ type: "FEED", lines: 2 }]);
		expect(job.lines[1].directives).toEqual([{ type: "CUT", mode: "PARTIAL" }]);
	});

	it("resolves styles onto each span rather than leaving a tag stack", () => {
		// Two short lines rather than one nested string, and a roomier line limit than the shared
		// fixture's twenty characters: a tag written with named attributes takes more source than the
		// shared fixture budgets for, and the point being made is about the output, not the input.
		const roomy: CompileLimits = { ...limits, maxLineChars: 60 };
		const request = readRequest(
			{ data: "<size width=2 height=2>x</size>\n<bold>y</bold>" },
			settings,
			MAX_VARIABLE_VALUE_CHARS,
		);
		const job = compile("job-1", "kitchen", request, roomy, settings);

		expect(job.lines[0].spans[0].widthMult).toBe(2);
		expect(job.lines[0].spans[0].heightMult).toBe(2);
		expect(job.lines[1].spans[0].bold).toBe(true);
	});

	it("does not count directive-only lines as printed lines", () => {
		// A cut emits its command without advancing the paper, so it must not count against the
		// output limit or be reported as a printed line.
		const job = run({ data: "one\n<cut>" });

		expect(job.lines).toHaveLength(2);
		expect(
			countTextLines(
				[{ align: "LEFT", wrap: null, spans: [], fills: [], directives: [{ kind: "CUT", mode: "FULL" }] }],
				settings,
			),
		).toBe(0);
	});

	it("compiles an empty document into one blank line", () => {
		const job = run({ data: "" });

		expect(job.lines).toHaveLength(1);
		expect(job.lines[0].spans).toHaveLength(0);
		expect(compiledJobSchema.safeParse(job).success).toBe(true);
	});

	describe("per-line wrapping", () => {
		// The shared limits allow twenty characters per line, which a tagged line exceeds
		// before it ever reaches the wrapper. Roomier here so the tag is what is being tested.
		const roomy: CompileLimits = {
			...DEFAULT_LIMITS,
			maxLineChars: 60,
			maxTotalChars: 200,
			maxOutputLines: 6,
		};

		/** Compiles against the ten-column fixture, with the device default under test. */
		const wrapping = (body: unknown, defaultWrap = true) => {
			const merged = { ...settings, defaultWrap };
			return compile("job", "kitchen", readRequest(body, merged, MAX_VARIABLE_VALUE_CHARS), roomy, merged);
		};

		it("leaves a <nowrap> line intact while its neighbours wrap", () => {
			// At width 10, "ab ab ab ab" wraps to two lines; the tagged twin stays one.
			const job = wrapping({ data: "ab ab ab ab\n<nowrap>ab ab ab ab</nowrap>" });

			expect(job.lines).toHaveLength(3);
		});

		it("wraps a <wrap> line when the device default is off", () => {
			const job = wrapping({ data: "<wrap>ab ab ab ab</wrap>" }, false);

			expect(job.lines).toHaveLength(2);
		});

		it("follows the device default when no tag is present", () => {
			expect(wrapping({ data: "ab ab ab ab" }, false).lines).toHaveLength(1);
			expect(wrapping({ data: "ab ab ab ab" }, true).lines).toHaveLength(2);
		});

		it("counts lines produced by a tag against the output limit", () => {
			const tight: CompileLimits = { ...roomy, maxOutputLines: 1 };
			const merged = { ...settings, defaultWrap: false };

			expect(() =>
				compile(
					"job",
					"kitchen",
					readRequest({ data: "<wrap>ab ab ab ab</wrap>" }, merged, MAX_VARIABLE_VALUE_CHARS),
					tight,
					merged,
				),
			).toThrow(ApiError);
		});
	});

	describe("request fields", () => {
		it("rejects the removed wrap field and names its replacement", () => {
			const failure = error({ data: "x", wrap: false });

			expect(failure.code).toBe("unknown_field");
			expect(failure.message).toContain("<nowrap>");
		});

		it("rejects a misspelled field", () => {
			expect(error({ data: "x", linefeeed: "LF" }).code).toBe("unknown_field");
		});

		it("still accepts data and linefeed", () => {
			expect(() => run({ data: "x", linefeed: "CRLF" })).not.toThrow();
		});

		it("refuses an array in data with a message naming the change", () => {
			const thrown = refusal(() => readRequest({ data: ["a", "b"] }, settings, MAX_VARIABLE_VALUE_CHARS));

			expect(thrown.code).toBe("invalid_type");
			expect(thrown.message).toBe(
				"'data' is no longer an array of lines. Send one string, with a newline between lines.",
			);
		});

		it("refuses a non-string data", () => {
			expect(refusal(() => readRequest({ data: 7 }, settings, MAX_VARIABLE_VALUE_CHARS)).message).toMatch(
				/must be a string/,
			);
		});

		it("keeps the request's data normalised", () => {
			expect(readRequest({ data: "a\r\nb" }, settings, MAX_VARIABLE_VALUE_CHARS).data).toBe("a\nb");
		});
	});

	// -----------------------------------------------------------------------
	// Fills
	// -----------------------------------------------------------------------

	/** Flattens one compiled wire line back to the characters that would print. */
	const printed = (line: { spans: { text: string }[] }): string => line.spans.map((span) => span.text).join("");

	it("pads a fill to the device's width", () => {
		const job = run({ data: "a<fill>b" });

		expect(printed(job.lines[0])).toBe(`a${" ".repeat(8)}b`);
	});

	/**
	 * A filled line is exactly the paper's width, and the wrapper breaks on more than that, so it
	 * survives whole. Worth pinning: the property falls out of the wrapper rather than being stated
	 * anywhere, and `defaultWrap` is on in this fixture.
	 */
	it("does not wrap a line it filled", () => {
		const job = run({ data: "a<fill>b" });

		expect(job.lines).toHaveLength(1);
	});

	it("fills the same markup differently for a narrower device", () => {
		const request = readRequest({ data: "a<fill>b" }, settings, MAX_VARIABLE_VALUE_CHARS);
		const narrow = compile("job-1", "kitchen", request, limits, { ...settings, columns: 6 });

		expect(printed(narrow.lines[0])).toBe(`a${" ".repeat(4)}b`);
	});

	/**
	 * A fill is a compile-time instruction with no wire representation, and that is enforced by
	 * construction: `toWireLine` builds each line from a fixed shape and the wire schema has no such
	 * field. So this pins the *wire's shape*, not fill resolution — it passes whether or not
	 * resolution ran. Its value is that a later `toWireLine` rewritten as a spread of the whole line
	 * fails here, rather than shipping the agent a field it has no idea what to do with.
	 */
	it("carries no fill across the wire", () => {
		const job = run({ data: "a<fill>b" });

		expect(compiledJobSchema.safeParse(job).success).toBe(true);
		expect(job.lines[0]).not.toHaveProperty("fills");
	});

	/**
	 * The preview collects every line's errors without a device in hand, so a fill character has
	 * to be checkable before the column count exists. That is why the charset pass runs first.
	 */
	it("reports an unprintable fill character with no column count in hand", () => {
		const errors = collectDocumentErrors(
			{ data: "a<fill char=€>b", linefeed: "LF", variables: {} },
			{ ...settings, codepage: "CP437" },
			null,
			limits,
		);

		expect(errors).toHaveLength(1);
		expect(errors[0].code).toBe("unsupported_character");
	});
});

/**
 * Coverage for the line budget's treatment of blocks and rules.
 *
 * The device fixture is identical to the one in "compile pipeline" above — ten columns, CP858 —
 * so a request accepted or measured there is accepted and measured the same way here.
 */
describe("block line budget", () => {
	/**
	 * Two images as the pre-pass resolves them, one stored and one remote.
	 *
	 * Ten columns is 120 dots, so the portrait logo is exactly the paper's width and twice its
	 * height (eight lines of 30 dots), and halving its width halves the paper it costs. Sizes chosen
	 * to divide evenly so the expected line counts below can be checked by eye rather than
	 * recomputed by the same arithmetic they are meant to be testing.
	 */
	const IMAGES = new Map([
		["logo", { width: 120, height: 240 }],
		["https://x.test/l.png?v=2", { width: 240, height: 120 }],
	]);

	const SETTINGS: CompileSettings = {
		columns: 10,
		codepage: "CP858",
		onUnsupported: "REJECT",
		defaultWrap: true,
		defaultLinefeed: "LF",
		images: IMAGES,
		fonts: new Map(),
		variables: null,
	};

	/**
	 * The same device on 80mm paper, for the symbol cases.
	 *
	 * They need it now: a QR code is a couple of hundred dots wide and the ten-column paper above is
	 * 120, so the compiler refuses the symbol outright — which is a real property, tested in its own
	 * right below, but a different one from the height accounting these cases are about. The image
	 * cases stay on the narrow paper, where their arithmetic stays legible.
	 */
	const WIDE_SETTINGS: CompileSettings = { ...SETTINGS, columns: 42 };

	/** Roomy enough that no character limit fires: these cases are about the line budget. */
	const BUDGET_LIMITS: CompileLimits = {
		...DEFAULT_LIMITS,
		maxLineChars: 80,
		maxTotalChars: 400,
		maxOutputLines: 400,
	};

	it("charges a QR code its printed height, not one line", () => {
		const plain = countOutputLines({ data: "Hello", linefeed: "LF", variables: {} }, WIDE_SETTINGS, BUDGET_LIMITS);
		const withQr = countOutputLines(
			{ data: "Hello\n<qr>https://example.com/o/1</qr>", linefeed: "LF", variables: {} },
			WIDE_SETTINGS,
			BUDGET_LIMITS,
		);
		expect(withQr - plain).toBeGreaterThan(1);
	});

	/**
	 * Nothing else in the system refuses this.
	 *
	 * A symbol wider than the print head prints with bars missing off the right edge, and a barcode
	 * with bars missing is not a narrower barcode — it is one that will not scan, found out by
	 * whoever is holding the receipt. It was left to the preview's over-wide marker until that
	 * marker turned out to be wrong for Code 128 and for ITF, so the refusal is here now, where it
	 * fails closed.
	 *
	 * Both sides of the boundary, and the message has to name the tag and the two widths: an error
	 * saying only "too wide" leaves the caller guessing which of several symbols and by how much.
	 */
	it("refuses a symbol wider than the device's paper, naming the tag and its column", () => {
		// Wrapped in an alignment so the tag is not at column 1, which is what shows the column
		// really travelled from the parser rather than being a constant the compiler made up.
		const tagged = "<align to=center><qr size=8>https://example.com/o/1</qr></align>";
		const thrown = (() => {
			try {
				countOutputLines({ data: `Hello\n${tagged}`, linefeed: "LF", variables: {} }, SETTINGS, BUDGET_LIMITS);
				return null;
			} catch (error) {
				return error as ApiError;
			}
		})();

		expect(thrown).toBeInstanceOf(ApiError);
		expect(thrown?.code).toBe("symbol_too_wide");
		expect(thrown?.status).toBe(422);
		expect(thrown?.details).toMatchObject({ line: 2, column: tagged.indexOf("<qr size=8>") + 1, detail: "qr" });
		expect(thrown?.message).toMatch(/200 dots wide, more than the 120/);

		// The same symbol on paper wide enough for it compiles, so this is the width and not the tag.
		expect(() =>
			countOutputLines({ data: tagged, linefeed: "LF", variables: {} }, WIDE_SETTINGS, BUDGET_LIMITS),
		).not.toThrow();
	});

	it("charges a drawer pulse nothing, because it prints nothing", () => {
		const plain = countOutputLines({ data: "Hello", linefeed: "LF", variables: {} }, SETTINGS, BUDGET_LIMITS);
		const withDrawer = countOutputLines(
			{ data: "Hello\n<drawer>", linefeed: "LF", variables: {} },
			SETTINGS,
			BUDGET_LIMITS,
		);
		expect(withDrawer).toBe(plain);
	});

	it("charges a barcode and a PDF417 symbol exactly their measured height", () => {
		const plain = countOutputLines({ data: "Hello", linefeed: "LF", variables: {} }, WIDE_SETTINGS, BUDGET_LIMITS);

		const barcodeHeight = symbolGeometry({
			kind: "BARCODE",
			system: "EAN13",
			content: "1234567890128",
		}).heightLines;
		const withBarcode = countOutputLines(
			{ data: "Hello\n<barcode type=EAN13>1234567890128</barcode>", linefeed: "LF", variables: {} },
			WIDE_SETTINGS,
			BUDGET_LIMITS,
		);
		expect(withBarcode - plain).toBe(barcodeHeight);

		const pdf417Height = symbolGeometry({ kind: "PDF417", content: "ORDER-1", errorLevel: 1 }).heightLines;
		const withPdf417 = countOutputLines(
			{ data: "Hello\n<pdf417>ORDER-1</pdf417>", linefeed: "LF", variables: {} },
			WIDE_SETTINGS,
			BUDGET_LIMITS,
		);
		expect(withPdf417 - plain).toBe(pdf417Height);
	});

	// A pre-existing bug: `<hr>` produces a RULE directive and no spans, so `isDirectiveOnly`
	// saw it as empty and charged it nothing, even though `toWireLine` expands it to a full line
	// of dashes that really prints. Fixed alongside the block accounting this describe block
	// exists to add, because leaving a known undercount inside the function being rewritten here
	// is worse than the small behaviour change of charging a rule what it actually costs.
	it("charges a rule one line, since it prints as a full line of dashes", () => {
		const plain = countOutputLines({ data: "Hello", linefeed: "LF", variables: {} }, SETTINGS, BUDGET_LIMITS);
		const withRule = countOutputLines({ data: "Hello\n<hr>", linefeed: "LF", variables: {} }, SETTINGS, BUDGET_LIMITS);
		expect(withRule - plain).toBe(1);
	});

	it("charges an image the paper its dots will cover", () => {
		// 120 dots wide, so 240 dots tall, which is eight lines of 30.
		expect(
			countOutputLines({ data: "<image>logo</image>", linefeed: "LF", variables: {} }, SETTINGS, BUDGET_LIMITS),
		).toBe(8);
	});

	it("charges a half-width image half the paper", () => {
		expect(
			countOutputLines(
				{ data: "<image width=50>logo</image>", linefeed: "LF", variables: {} },
				SETTINGS,
				BUDGET_LIMITS,
			),
		).toBe(4);
	});

	it("charges a URL image from its own dimensions, the same as a stored one", () => {
		// Landscape, so at full width it is half as tall as the paper is wide: 60 dots, two lines.
		expect(
			countOutputLines(
				{ data: "<image>https://x.test/l.png?v=2</image>", linefeed: "LF", variables: {} },
				SETTINGS,
				BUDGET_LIMITS,
			),
		).toBe(2);
	});

	it("refuses a job whose images do not fit, the same as one whose text does not", () => {
		const limits: CompileLimits = {
			...DEFAULT_LIMITS,
			maxLineChars: 40,
			maxTotalChars: 100,
			maxOutputLines: 7,
		};
		const request = readRequest({ data: "<image>logo</image>", linefeed: "LF" }, SETTINGS, MAX_VARIABLE_VALUE_CHARS);

		expect(() => compile("job-1", "kitchen", request, limits, SETTINGS)).toThrow(ApiError);
	});

	/**
	 * An image that nobody resolved is a fault on this side, not a bad request: the pre-pass either
	 * produced its size or refused the whole job by name. Charging it nothing would be worse than
	 * failing, because the job would print an image the budget never counted.
	 */
	it("refuses to charge an image nobody resolved, rather than charging it nothing", () => {
		expect(() =>
			countOutputLines({ data: "<image>missing</image>", linefeed: "LF", variables: {} }, SETTINGS, BUDGET_LIMITS),
		).toThrow(/missing/);
	});

	it("charges a line carrying both text and a drawer pulse exactly one line", () => {
		const withText = countOutputLines({ data: "Hello", linefeed: "LF", variables: {} }, SETTINGS, BUDGET_LIMITS);
		const withTextAndDrawer = countOutputLines(
			{ data: "Hello<drawer>", linefeed: "LF", variables: {} },
			SETTINGS,
			BUDGET_LIMITS,
		);
		expect(withTextAndDrawer).toBe(withText);
	});

	it("carries block directives to the wire unchanged, unlike a rule", () => {
		const limits: CompileLimits = {
			...DEFAULT_LIMITS,
			maxLineChars: 60,
			maxTotalChars: 400,
			maxOutputLines: 30,
		};
		const request = readRequest(
			{
				data: [
					"<qr size=8>https://example.com/o/1</qr>",
					"<barcode type=EAN13>1234567890128</barcode>",
					"<pdf417 level=4>ORDER-1</pdf417>",
					"<drawer pin=5>",
				].join("\n"),
				linefeed: "LF",
			},
			WIDE_SETTINGS,
			MAX_VARIABLE_VALUE_CHARS,
		);
		const job = compile("job-1", "kitchen", request, limits, WIDE_SETTINGS);

		// Both feeds always travel. A QR code is fed nothing after it, and a barcode on to the next whole
		// line, which for its 100 dots is 20 more.
		expect(job.lines[0].directives).toEqual([
			{ type: "QR", content: "https://example.com/o/1", size: 8, feedBefore: 0, feedAfter: 0 },
		]);
		expect(job.lines[1].directives).toEqual([
			{ type: "BARCODE", system: "EAN13", content: "1234567890128", feedBefore: 0, feedAfter: 20 },
		]);
		// `columns` is the exception to "unchanged": the symbol's layout is measured here and has to
		// travel, because the printer's own default is to choose one. See `directiveSchema`.
		expect(job.lines[2].directives).toEqual([
			{
				type: "PDF417",
				content: "ORDER-1",
				errorLevel: 4,
				columns: pdf417Columns(symbolGeometry({ kind: "PDF417", content: "ORDER-1", errorLevel: 4 }).widthDots),
				feedBefore: 0,
				feedAfter: 0,
			},
		]);
		expect(job.lines[3].directives).toEqual([{ type: "DRAWER", pin: 5 }]);
		expect(compiledJobSchema.safeParse(job).success).toBe(true);
	});
});

/**
 * How an image leaves the compiler, which is by one of two routes.
 *
 * A stored asset's dots reached the agent with its configuration, so the job names them. Anything
 * else — a URL, or a stored asset at a width nobody synced — has its dots put in the job. The
 * pre-pass decides which by whether it produced a raster; this is where that decision is read.
 */
describe("images on the wire", () => {
	/** A raster of the stated size, all paper, as the pre-pass would hand one over. */
	const raster = (widthDots: number, heightDots: number) => ({
		widthDots,
		heightDots,
		packed: Buffer.alloc(Math.ceil(widthDots / 8) * heightDots),
	});

	// Ten columns is 120 dots, which is the width the agent's rasters were synced at.
	const SETTINGS: CompileSettings = {
		columns: 10,
		codepage: "CP858",
		onUnsupported: "REJECT",
		defaultWrap: true,
		defaultLinefeed: "LF",
		images: new Map([
			// Stored: full width needs nothing in the job, half width does.
			["logo", { width: 120, height: 240, inline: new Map([[60, raster(60, 120)]]) }],
			// Stored, and nobody produced the half-width dots it would need.
			["stamp", { width: 120, height: 120, inline: new Map() }],
			// A URL, whose dots can never be pre-synced.
			["https://x.test/l.png", { width: 240, height: 120, inline: new Map([[120, raster(120, 60)]]) }],
		]),
		fonts: new Map(),
		variables: null,
	};

	const limits: CompileLimits = {
		...DEFAULT_LIMITS,
		maxLineChars: 60,
		maxTotalChars: 200,
		maxOutputLines: 40,
	};

	const directivesFor = (markup: string) => {
		const request = readRequest({ data: markup, linefeed: "LF" }, SETTINGS, MAX_VARIABLE_VALUE_CHARS);
		const job = compile("job-1", "kitchen", request, limits, SETTINGS);
		expect(compiledJobSchema.safeParse(job).success).toBe(true);
		return job.lines[0].directives;
	};

	it("names a stored image at the paper's width, rather than sending its dots again", () => {
		expect(directivesFor("<image>logo</image>")).toEqual([
			{ type: "IMAGE", source: { kind: "REF", ref: "logo", widthDots: 120 }, feedBefore: 0, feedAfter: 0 },
		]);
	});

	it("carries a URL image's dots inside the job, because nothing could have pre-synced them", () => {
		expect(directivesFor("<image>https://x.test/l.png</image>")).toEqual([
			{
				type: "IMAGE",
				source: { kind: "INLINE", widthDots: 120, heightDots: 60, data: Buffer.alloc(15 * 60).toString("base64") },
				feedBefore: 0,
				feedAfter: 0,
			},
		]);
	});

	/**
	 * Half a paper width is not a width any raster was synced at, and shrinking one that was would
	 * resample dots already reduced to black and white. So these dots ride in the job like a URL's.
	 */
	it("carries a stored image's dots when its printed width is not the one that was synced", () => {
		expect(directivesFor("<image width=50>logo</image>")).toEqual([
			{
				type: "IMAGE",
				source: { kind: "INLINE", widthDots: 60, heightDots: 120, data: Buffer.alloc(8 * 120).toString("base64") },
				feedBefore: 0,
				feedAfter: 0,
			},
		]);
	});

	/**
	 * Naming a width the agent was never sent would produce a job that is accepted here and fails
	 * behind the printer, which is the failure this whole pipeline exists to avoid.
	 */
	it("refuses to name a width nobody synced, rather than sending a reference the agent cannot resolve", () => {
		expect(() => directivesFor("<image width=50>stamp</image>")).toThrow(/stamp/);
	});
});

/**
 * Substitution inside the compile itself, once `settings.variables` carries a context.
 *
 * 42 columns rather than the ten-column fixture above: the wrapping case needs paper wide enough
 * that a substituted value's length, not some incidental tag, is what decides whether it wraps.
 */
describe("compiling with variables", () => {
	const limits = (): CompileLimits => ({
		...DEFAULT_LIMITS,
		maxLineChars: 200,
		maxTotalChars: 500,
		maxOutputLines: 10,
	});

	const settings = (): CompileSettings => ({
		columns: 42,
		codepage: "CP858",
		onUnsupported: "REJECT",
		defaultWrap: true,
		defaultLinefeed: "LF",
		images: new Map(),
		fonts: new Map(),
		variables: null,
	});

	const withVariables = (entries: Record<string, string>): CompileSettings => ({
		...settings(),
		variables: { values: new Map(Object.entries(entries)), maxPerElement: 100 },
	});

	it("substitutes into a compiled line", () => {
		const job = compile(
			"j",
			"counter",
			{ data: "Call {phone}", linefeed: "LF", variables: {} },
			limits(),
			withVariables({ phone: "010" }),
		);

		expect(job.lines[0].spans.map((span) => span.text).join("")).toBe("Call 010");
	});

	it("leaves braces alone when the compile has no variable context", () => {
		const job = compile("j", "counter", { data: "Call {phone}", linefeed: "LF", variables: {} }, limits(), settings());

		expect(job.lines[0].spans.map((span) => span.text).join("")).toBe("Call {phone}");
	});

	it("charges a substituted line the width it actually prints", () => {
		const long = "x".repeat(60);
		const job = compile(
			"j",
			"counter",
			{ data: "{v}", linefeed: "LF", variables: {} },
			limits(),
			withVariables({ v: long }),
		);

		// 60 characters across 42 columns wraps to two lines. If this is one, the wrapper ran before
		// substitution and the paper's width was measured against the wrong text.
		expect(job.lines).toHaveLength(2);
	});
});

/**
 * The receipt as one string, which is what `data` carries.
 *
 * A wider device than the fixtures above — 42 columns — because these cases are about lines that
 * span each other and about a receipt whose exact bytes are pinned below.
 */
describe("a document in one string", () => {
	const LIMITS: CompileLimits = DEFAULT_LIMITS;

	const SETTINGS: CompileSettings = {
		columns: 42,
		codepage: "CP437",
		onUnsupported: "REJECT",
		defaultWrap: true,
		defaultLinefeed: "LF",
		images: new Map(),
		fonts: new Map(),
		variables: null,
	};

	const settingsWith = (overrides: Partial<CompileSettings>): CompileSettings => ({ ...SETTINGS, ...overrides });

	const request = (data: string): PrintRequest => ({ data, linefeed: "LF", variables: {} });

	it("charges line and total character limits per line, skipping the inside of a content tag", () => {
		const wrapped = `<image>\n${"x".repeat(300)}\n</image>`;
		expect(() => layOut(request(wrapped), settingsWith({ images: imagesFor("x".repeat(300)) }), LIMITS)).not.toThrow();

		const thrown = refusal(() => layOut(request("y".repeat(300)), settingsWith({}), LIMITS));
		expect(thrown.code).toBe("line_too_long");
		expect(thrown.details).toEqual({ line: 1 });
	});

	it("reports a markup error with the document line", () => {
		const thrown = refusal(() => layOut(request("ok\n<bold>open"), settingsWith({}), LIMITS));

		expect(thrown.code).toBe("unclosed_tag");
		expect(thrown.details).toMatchObject({ line: 2, column: 1 });
	});

	it("compiles a spanning scope into styled lines on the wire", () => {
		const job = compile("j", "d", request("<bold>a\nb</bold>"), LIMITS, settingsWith({}));

		expect(job.lines.map((line) => line.spans[0])).toMatchObject([
			{ text: "a", bold: true },
			{ text: "b", bold: true },
		]);
	});

	/**
	 * A configured face has no ESC/POS command to select it, so the printer cannot draw the line and
	 * this server does — as dots, sent inline, charged against the line budget by the paper they
	 * occupy rather than by the one line the text would have cost.
	 */
	it("emits a raster line as an inline image on the wire, charged by height", () => {
		const job = compile(
			"j",
			"d",
			request("<text font=mono size=40>Hi</text>"),
			LIMITS,
			settingsWith({ fonts: new Map([["mono", bundledFace()]]) }),
		);

		expect(job.lines[0].spans).toEqual([]);
		expect(job.lines[0].directives[0]).toMatchObject({ type: "IMAGE", source: { kind: "INLINE", widthDots: 504 } });
		expect(
			countOutputLines(
				request("<text font=mono size=40>Hi</text>"),
				settingsWith({ fonts: new Map([["mono", bundledFace()]]) }),
				LIMITS,
			),
		).toBe(2);
	});

	/**
	 * The budget is over the whole job rather than over any one raster, because a receipt whose dots
	 * together exceed what a frame carries is unsendable however lawful each picture is on its own.
	 */
	it("refuses a job whose rasters exceed the budget", () => {
		const settings = settingsWith({ fonts: new Map([["mono", bundledFace()]]) });
		const thrown = refusal(() =>
			compile("j", "d", request("<text font=mono size=200>A</text>"), { ...LIMITS, maxRasterBytes: 1000 }, settings),
		);

		expect(thrown.code).toBe("raster_budget_exceeded");
		expect(thrown.details).toMatchObject({ limit: 1000 });
	});

	/**
	 * The per-raster cap, which the job-wide budget does not imply. A line of text at a large enough
	 * font size is a picture the wire will not carry on its own, and one that compiled cleanly here
	 * would fail serialisation at send time — a 500 for the caller and a job stuck at `QUEUED`.
	 *
	 * Sized from `IMAGE_LIMITS.maxRasterChars` itself rather than from a font size and a string
	 * chosen to overshoot whatever the cap happens to be today — the property under test is the
	 * refusal, not any one number that used to exceed it. Reaching that many dots through a real
	 * drawn line would mean rendering tens of millions of glyph pixels, so the oversized raster is
	 * built directly and fed to the same check `compile` runs, exactly as its own doc comment
	 * invites.
	 */
	it("refuses a drawn line larger than one raster may be on the wire", () => {
		const widthDots = dotWidth(SETTINGS.columns);
		const rowBytes = Math.ceil(widthDots / 8);
		// However the cap is packed into characters, this many raw bytes is always over it: at four
		// base64 characters per three bytes, `cap` bytes already encode to `cap * 4/3` characters.
		const heightDots = Math.ceil(IMAGE_LIMITS.maxRasterChars / rowBytes) + 1;

		const thrown = refusal(() =>
			requireRasterFitsTheWire({ widthDots, heightDots, packed: Buffer.alloc(rowBytes * heightDots) }, 1),
		);

		expect(thrown.code).toBe("image_too_large");
		expect(thrown.details).toMatchObject({ line: 1, limit: IMAGE_LIMITS.maxRasterChars });
	});

	/**
	 * A cut, a feed and a drawer pulse are commands to the printer rather than dots, so there is
	 * nothing for the layout engine to draw and no place on a drawn line for them. Reported as the
	 * caller's mistake, with the column, rather than as a fault.
	 */
	it("refuses a printer command on a drawn line, naming its column", () => {
		const settings = settingsWith({ fonts: new Map([["mono", bundledFace()]]) });
		const thrown = refusal(() =>
			compile("j", "d", request("<text font=mono size=40>Total</text><drawer>"), LIMITS, settings),
		);

		expect(thrown.code).toBe("misplaced_block");
		expect(thrown.details).toMatchObject({ line: 1, column: 37, detail: "drawer" });
	});

	/**
	 * The printer draws a whole-line image itself, so nothing is gained by drawing it here — and a
	 * great deal is lost: a stored asset at the paper's width would stop naming the raster the agent
	 * already holds and start carrying its dots on every receipt.
	 */
	it("keeps a whole-line image on the native path", () => {
		const job = compile("j", "d", request("<image>logo</image>"), LIMITS, settingsWith({ images: imagesFor("logo") }));

		expect(job.lines[0].directives[0]).toMatchObject({ type: "IMAGE", source: { kind: "REF" } });
	});

	/**
	 * A box, drawn as one raster line: an inline image beside styled text, closed by a rule and a
	 * cut. A receipt header — an icon and a title, aligned together in a box — compiled end to end
	 * rather than laid out node by node as `layout.test.ts` checks it.
	 */
	it("compiles a receipt's icon-and-title header box to one raster line", () => {
		const source =
			"<box>\n<align to=center><image>moon</image> <size width=2 height=2><bold>ASTRONOMY</bold></size></align>\n</box>\n<hr>\n<cut>";
		const job = compile(
			"j",
			"d",
			request(source),
			LIMITS,
			settingsWith({ images: imagesFor("moon", { natural: true }) }),
		);

		expect(job.lines).toHaveLength(3);
		expect(job.lines[0].directives[0]).toMatchObject({ type: "IMAGE", source: { kind: "INLINE" } });
		expect(job.lines[1].spans[0].text).toHaveLength(42);
		expect(job.lines[2].directives[0]).toEqual({ type: "CUT", mode: "FULL" });
	});

	it("charges a table by its height in lines", () => {
		const source = "<table>\n<row><cell>a</cell></row>\n<row><cell>b</cell></row>\n</table>";
		expect(countOutputLines(request(source), settingsWith({}), LIMITS)).toBe(Math.ceil((2 * 36 + 3) / 30));
	});

	it("reports a table width error with the cell's line and column", () => {
		const thrown = refusal(() =>
			layOut(
				request("<table>\n<row><cell width=70>a</cell><cell width=40>b</cell></row>\n</table>"),
				settingsWith({}),
				LIMITS,
			),
		);

		expect(thrown.code).toBe("invalid_attribute");
		// The second cell, whose width is the one that took the row's claims past 100%.
		expect(thrown.details).toMatchObject({ line: 2, column: 29 });
	});

	/**
	 * The proof that nothing about the printed result changed when `data` stopped being an array.
	 *
	 * The expectation is not written from memory: it is the wire this same receipt compiled to before
	 * the parser was rewritten, captured by running the old compiler over the same six elements.
	 */
	it("produces identical wire bytes for legacy single-line markup joined by newlines", () => {
		const legacy = [
			"<align to=center><bold>THE CORNER CAFE</bold></align>",
			"<hr>",
			"Coffee<fill>2.50",
			"<bold>Total<fill>5.50</bold>",
			"<feed lines=3>",
			"<cut>",
		];
		const job = compile("j", "d", request(legacy.join("\n")), LIMITS, settingsWith({}));

		expect(job.lines).toEqual(EXPECTED_LEGACY_WIRE);
	});
});

/**
 * Margin and pad on every tag that takes them, as they reach the wire.
 *
 * Each case writes room above, below and beside one element and reads back the feeds and insets its
 * line carries, and what that costs the line budget: the feed before, the picture and the feed after,
 * rounded up to whole lines.
 */
describe("the room around an element on the wire", () => {
	/** An outline 104 by 40 dots, inset 8 from the sides and 10 from the top and bottom. */
	const framed = (() => {
		const canvas = new Canvas(120, 60);
		canvas.rect(8, 10, 104, 40, 2);
		return canvas.pack();
	})();
	const stamp = (() => {
		const canvas = new Canvas(40, 20);
		canvas.rect(0, 0, 40, 20, 2);
		return canvas.pack();
	})();
	const blank = (widthDots: number, heightDots: number) => ({
		widthDots,
		heightDots,
		packed: Buffer.alloc(Math.ceil(widthDots / 8) * heightDots),
	});

	const SETTINGS: CompileSettings = {
		columns: 10,
		codepage: "CP437",
		onUnsupported: "REPLACE",
		defaultWrap: true,
		defaultLinefeed: "LF",
		images: new Map([
			["framed", { width: 120, height: 60, inline: new Map([[120, framed]]) }],
			["narrow", { width: 120, height: 60, inline: new Map([[96, blank(96, 48)]]) }],
			["icon", { width: 40, height: 20, natural: stamp, inline: new Map() }],
		]),
		fonts: new Map([["mono", bundledFace()]]),
		variables: null,
	};
	const WIDE: CompileSettings = { ...SETTINGS, columns: 42 };
	const bitCount = (byte: number): number => (byte === 0 ? 0 : (byte & 1) + bitCount(byte >> 1));
	const LIMITS: CompileLimits = { ...DEFAULT_LIMITS, maxOutputLines: 200 };

	const run = (markup: string, settings = SETTINGS) =>
		compile("j", "d", { data: markup, linefeed: "LF", variables: {} }, LIMITS, settings);
	const first = (markup: string, settings = SETTINGS) => run(markup, settings).lines[0].directives[0];
	const cost = (markup: string, settings = SETTINGS) =>
		countOutputLines({ data: markup, linefeed: "LF", variables: {} }, settings, LIMITS);

	/** Checks the feeds of the one drawn line `markup` compiles to, and that it costs what they add up to. */
	const expectDrawnLine = (markup: string, feedBefore: number, feedAfter: number) => {
		const directive = first(markup);
		expect(directive, markup).toMatchObject({ type: "IMAGE", source: { kind: "INLINE" }, feedBefore, feedAfter });
		const height = directive.type === "IMAGE" && directive.source.kind === "INLINE" ? directive.source.heightDots : 0;
		expect(cost(markup), markup).toBe(Math.ceil((feedBefore + height + feedAfter) / 30));
	};

	it.each([
		["<text font=mono size=24 margin-top=30 margin-bottom=6>Hi</text>"],
		["<image margin-top=30 margin-bottom=6>icon</image> x"],
		["<bar value=50 margin-top=30 margin-bottom=6>"],
		["<box margin-top=30 margin-bottom=6>\nA\n</box>"],
		["<table margin-top=30 margin-bottom=6>\n<row><cell>A</cell></row>\n</table>"],
		["<chart type=bar margin-top=30 margin-bottom=6>\n<series>3,1</series>\n</chart>"],
		["<check margin-top=30 margin-bottom=6> milk"],
		["<list style=check margin-top=30 margin-bottom=6>\n<item>milk</item>\n</list>"],
		["<list style=check>\n<item margin-top=30 margin-bottom=6>milk</item>\n</list>"],
	])("feeds the room above and below a drawn line: %s", (markup) => {
		expectDrawnLine(markup, 30, 6);
	});

	it("takes the largest room either side asks for on a shared line", () => {
		expectDrawnLine("<image margin-top=12>icon</image><image margin=30,0,6>icon</image> x", 30, 6);
	});

	it("feeds a drawn line on to the next whole line when nothing sets its bottom", () => {
		const directive = first("<text font=mono size=24 margin-top=12>Hi</text>");
		const height = directive.type === "IMAGE" && directive.source.kind === "INLINE" ? directive.source.heightDots : 0;

		expect(directive).toMatchObject({ feedBefore: 12, feedAfter: (30 - ((12 + height) % 30)) % 30 });
	});

	it("draws the room around a rule inside a block into the block, not onto the wire", () => {
		const plain = first("<box>\n<hr>\n</box>");
		const roomy = first("<box>\n<hr margin=12,0>\n</box>");
		const heightOf = (directive: typeof plain) =>
			directive.type === "IMAGE" && directive.source.kind === "INLINE" ? directive.source.heightDots : 0;

		expect(roomy).toMatchObject({ feedBefore: 0 });
		expect(heightOf(roomy)).toBe(heightOf(plain) + 24);
	});

	it("feeds the top of text spanning lines above its first line only, and the bottom below its last", () => {
		const { lines } = run("<text font=mono size=24 margin=12,6,18>A\nB\nC</text>");
		const heightOf = (directive: (typeof lines)[number]["directives"][number]) =>
			directive.type === "IMAGE" && directive.source.kind === "INLINE" ? directive.source.heightDots : 0;
		const [first, middle, last] = lines.map((line) => line.directives[0]);

		expect(lines).toHaveLength(3);
		expect(first).toMatchObject({ feedBefore: 12, feedAfter: (30 - ((12 + heightOf(first)) % 30)) % 30 });
		expect(middle).toMatchObject({ feedBefore: 0, feedAfter: (30 - (heightOf(middle) % 30)) % 30 });
		expect(last).toMatchObject({ feedBefore: 0, feedAfter: 18 });
	});

	it("feeds the room around a rule drawn in a stored font, which is a drawn line of its own", () => {
		const { lines } = run("<text font=mono>\n<hr margin=6,12>\n</text>");

		expect(lines).toHaveLength(1);
		expect(lines[0].directives[0]).toMatchObject({
			type: "IMAGE",
			source: { kind: "INLINE" },
			feedBefore: 6,
			feedAfter: 6,
		});
	});

	it("trims blank rows off a drawn line with a negative margin, and never its ink", () => {
		const plain = first("<image>icon</image> x");
		const trimmed = first("<image margin=-240,0>icon</image> x");
		const heightOf = (directive: typeof plain) =>
			directive.type === "IMAGE" && directive.source.kind === "INLINE" ? directive.source.heightDots : 0;

		const ink = (directive: typeof plain) =>
			directive.type === "IMAGE" && directive.source.kind === "INLINE"
				? [...Buffer.from(directive.source.data, "base64")].reduce((sum, byte) => sum + bitCount(byte), 0)
				: 0;

		// The text row is 24 dots and the stamp 20, so four rows are blank and go. Every dot of ink stays.
		expect(heightOf(trimmed)).toBe(20);
		expect(heightOf(plain)).toBe(24);
		expect(ink(trimmed)).toBe(ink(plain));
		expect(trimmed).toMatchObject({ feedBefore: 0 });
	});

	it("sends a QR code's room as feeds and insets, and costs it whole lines", () => {
		const directive = first("<qr margin=12,24>x</qr>", WIDE);
		const height = symbolGeometry({ kind: "QR", content: "x", size: 6 }).heightDots;

		expect(directive).toEqual({
			type: "QR",
			content: "x",
			size: 6,
			feedBefore: 12,
			feedAfter: 12,
			insetLeft: 24,
			insetRight: 24,
		});
		expect(cost("<qr margin=12,24>x</qr>", WIDE)).toBe(Math.ceil((24 + height) / 30));
	});

	it("feeds a barcode on to the next whole line from below its top room", () => {
		const markup = "<barcode type=CODE128 margin-top=30>AB</barcode>";

		// 30 + 100 dots end 20 short of the fifth line.
		expect(first(markup, WIDE)).toMatchObject({ type: "BARCODE", feedBefore: 30, feedAfter: 20 });
		expect(cost(markup, WIDE)).toBe(5);
		expect(first("<barcode type=CODE128 margin-bottom=0>AB</barcode>", WIDE)).toMatchObject({ feedAfter: 0 });
	});

	it("reads a negative margin on a symbol as no room, since the printer draws it", () => {
		expect(first("<pdf417 margin=-30>x</pdf417>", WIDE)).toMatchObject({
			type: "PDF417",
			feedBefore: 0,
			feedAfter: 0,
		});
		expect(first("<pdf417 margin=-30>x</pdf417>", WIDE)).not.toHaveProperty("insetLeft");
	});

	it("adds a symbol's pad to its margin, since it has no border to pad inside", () => {
		expect(first("<qr margin-top=6 pad-top=6>x</qr>", WIDE)).toMatchObject({ feedBefore: 12 });
	});

	it("refuses a symbol whose margins leave too little paper for it", () => {
		const thrown = refusal(() => run("<qr margin=0,240>x</qr>", WIDE));

		expect(thrown.message).toMatch(/its margins take 480 more/);
	});

	it("refuses an image whose side room leaves none of the paper to print it on", () => {
		// Ten columns are 120 dots, all of which 60 a side takes.
		const thrown = refusal(() => run("x\n<image margin=6,60>framed</image>"));

		expect(thrown).toMatchObject({ code: "invalid_attribute", details: { line: 2, column: 1, detail: "margin" } });
		expect(thrown.message).toBe(
			"This <image> takes 120 dots of room beside it, which leaves nothing of the 120 dots this device's paper has. Take room off its sides.",
		);
	});

	it("refuses a block whose side room leaves none of the width it is offered", () => {
		expect(refusal(() => run("<box margin=0,60>\nA\n</box>")).message).toBe(
			"This <box> takes 120 dots of room beside it, which leaves nothing of the 120 dots this device's paper has. Take room off its sides.",
		);
		// Inside a box with its 1-dot border and 6-dot pad, 106 of the 120 dots are left to offer.
		const nested = refusal(() => run("<box>\n<hr margin=0,53>\n</box>"));
		expect(nested).toMatchObject({ code: "invalid_attribute", details: { line: 2, column: 1, detail: "margin" } });
		expect(nested.message).toMatch(
			/<hr> takes 106 dots of room beside it, which leaves nothing of the 106 dots it is offered/,
		);
		expect(() => run("<box>\n<hr margin=0,52>\n</box>")).not.toThrow();
	});

	it("refuses a box whose border and pad leave none of its width for what it holds", () => {
		// Ten columns are 120 dots, and a single border takes one of them a side.
		const thrown = refusal(() => run("<box pad=0,59>\nA\n</box>"));

		expect(thrown).toMatchObject({ code: "invalid_attribute", details: { line: 1, column: 1, detail: "pad" } });
		expect(thrown.message).toBe(
			"This <box> takes 120 dots of border and pad beside its content, which leaves nothing of the 120 dots it is wide. Take pad off its sides.",
		);
		expect(() => run("<box pad=0,58>\nA\n</box>")).not.toThrow();
	});

	it("refuses a box whose margin and pad together leave nothing for what it holds", () => {
		// The margin leaves the box 60 dots, and its border and pad take all of them.
		expect(refusal(() => run("<box margin=0,30 pad=0,29>\nA\n</box>")).message).toBe(
			"This <box> takes 60 dots of border and pad beside its content, which leaves nothing of the 60 dots it is wide. Take pad off its sides.",
		);
		expect(() => run("<box margin=0,30 pad=0,28>\nA\n</box>")).not.toThrow();
	});

	it("refuses a table whose pad leaves a cell nothing for what it holds", () => {
		// Inside the 1-dot border 118 dots are left, 59 for each of the two columns.
		const table = (pad: number) => `<table pad=0,${pad}>\n<row><cell>A</cell><cell>B</cell></row>\n</table>`;
		const thrown = refusal(() => run(table(30)));

		expect(thrown).toMatchObject({ code: "invalid_attribute", details: { line: 1, column: 1, detail: "pad" } });
		expect(thrown.message).toBe(
			"This <table> takes 60 dots of pad beside each cell's content, which leaves nothing of the 59 dots its narrowest column has. Take pad off its sides.",
		);
		expect(() => run(table(29))).not.toThrow();
	});

	it("leaves a block whose pad is not written to the half cell it pads by, however narrow", () => {
		const cells = "<cell>A</cell>".repeat(12);

		expect(() => run(`<table>\n<row>${cells}</row>\n</table>`)).not.toThrow();
		expect(() => run("<box width=10>\nA\n</box>")).not.toThrow();
	});

	it("trims an image on a line of its own down to its ink, and sends the dots that are left", () => {
		const directive = first("<image margin=-30>framed</image>");

		expect(directive).toMatchObject({
			type: "IMAGE",
			source: { kind: "INLINE", widthDots: 104, heightDots: 40 },
			feedBefore: 0,
			// A bottom that is set, even to a trim, replaces the feed on to the next whole line.
			feedAfter: 0,
		});
		expect(cost("<image margin=-30>framed</image>")).toBe(2);
	});

	it("prints an image with side margins as a share of the paper they leave", () => {
		expect(first("<image margin=6,12>narrow</image>")).toMatchObject({
			type: "IMAGE",
			source: { kind: "INLINE", widthDots: 96, heightDots: 48 },
			feedBefore: 6,
			feedAfter: 6,
			insetLeft: 12,
			insetRight: 12,
		});
	});

	it.each([
		["<text font=mono>x <text font=a margin-left=6>y</text></text>", "<text font=mono>x <text font=a>y</text></text>"],
		["<text font=a margin-left=6>x</text> <image>icon</image>", "<text font=a>x</text> <image>icon</image>"],
	])("draws the room around the printer's own text on a line drawn as a picture: %s", (roomy, plain) => {
		const drawn = first(roomy);

		expect(drawn).toMatchObject({ type: "IMAGE", source: { kind: "INLINE" } });
		expect(drawn).not.toEqual(first(plain));
	});

	it.each([
		["<text font=a margin-left=6>a</text>", 1, 14, "margin-left"],
		["<list>\n<item><text font=b pad=6>a</text></item>\n</list>", 2, 20, "pad"],
		["<text font=a margin-bottom=6><text font=mono>a</text>\nb</text>", 1, 14, "margin-bottom"],
	])("refuses room around the printer's own text on a line it prints as characters: %s", (markup, line, column, name) => {
		const thrown = refusal(() => run(markup));

		expect(thrown).toMatchObject({ code: "invalid_attribute", details: { line, column, detail: name } });
		expect(thrown.message).toBe(
			`<text> ${name} applies to a stored font, or to the printer's own on a line drawn as a picture, not to text the printer prints as characters`,
		);
	});
});

/** The wire the six legacy elements above compiled to before `data` became one string. */
const EXPECTED_LEGACY_WIRE = [
	{
		align: "CENTER",
		spans: [
			{ text: "THE CORNER CAFE", bold: true, underline: 0, invert: false, widthMult: 1, heightMult: 1, font: "A" },
		],
		directives: [],
	},
	{
		align: "LEFT",
		spans: [
			{
				text: "------------------------------------------",
				bold: false,
				underline: 0,
				invert: false,
				widthMult: 1,
				heightMult: 1,
				font: "A",
			},
		],
		directives: [],
	},
	{
		align: "LEFT",
		spans: [
			{
				text: "Coffee                                2.50",
				bold: false,
				underline: 0,
				invert: false,
				widthMult: 1,
				heightMult: 1,
				font: "A",
			},
		],
		directives: [],
	},
	{
		align: "LEFT",
		spans: [
			{
				text: "Total                                 5.50",
				bold: true,
				underline: 0,
				invert: false,
				widthMult: 1,
				heightMult: 1,
				font: "A",
			},
		],
		directives: [],
	},
	{ align: "LEFT", spans: [], directives: [{ type: "FEED", lines: 3 }] },
	{ align: "LEFT", spans: [], directives: [{ type: "CUT", mode: "FULL" }] },
];
