package fi.natroutter.fenpos;

import com.google.gson.Gson;
import com.google.gson.GsonBuilder;
import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonNull;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import com.google.gson.JsonPrimitive;
import fi.natroutter.fenpos.device.Device;
import fi.natroutter.fenpos.device.DeviceRegistry;
import fi.natroutter.fenpos.enums.Codepage;
import fi.natroutter.fenpos.enums.FlowControl;
import fi.natroutter.fenpos.enums.Parity;
import fi.natroutter.fenpos.link.FrameCodec;
import fi.natroutter.fenpos.link.Frames;
import fi.natroutter.fenpos.link.IrRenderer;
import fi.natroutter.fenpos.link.ProtocolException;
import fi.natroutter.fenpos.markup.ImageResolver;
import fi.natroutter.fenpos.print.CompiledJob;
import fi.natroutter.fenpos.print.PrintCompiler;
import fi.natroutter.fenpos.print.PrintImages;
import fi.natroutter.fenpos.print.PrintRequestException;
import fi.natroutter.fenpos.print.TestPage;
import org.junit.jupiter.api.Assumptions;
import org.junit.jupiter.api.Test;

import java.io.IOException;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.nio.charset.CharsetEncoder;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Base64;
import java.util.Collections;
import java.util.HashSet;
import java.util.HexFormat;
import java.util.List;
import java.util.Set;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assertions.fail;

/**
 * Writes the golden fixtures the Rust agent is checked against.
 * <p>
 * Every expected value is produced by running this agent's own code at generation time, so the
 * fixtures record what the Java agent does rather than what anyone believes it does. Nothing here
 * runs unless the {@code fixtures.out} system property names the directory to write into, which
 * keeps it out of the normal suite. {@code tables.out} names the Rust source file that receives
 * the codepage tables.
 * <p>
 * A case that is meant to succeed and fails, or the reverse, stops the generation. Recording
 * whatever came out would let a typo in this corpus become a golden value.
 */
class RustFixtureDump {

    /** Fixture files: stable key order, readable markup, and nulls kept so every case has the same keys. */
    private static final Gson PRETTY = new GsonBuilder()
            .setPrettyPrinting()
            .disableHtmlEscaping()
            .serializeNulls()
            .create();

    /** Frames and request bodies, written the way a server would send them. */
    private static final Gson COMPACT = new GsonBuilder().disableHtmlEscaping().create();

    private static final HexFormat HEX = HexFormat.of();

    private static final String DEVICE = "kitchen";

    /** The characters every codepage case prints, whatever the table makes of them. */
    private static final String LATIN_SAMPLE = "ÄÖÅäöå€£§ñç";

    /** A character no supported codepage carries, so each one shows what it prints instead. */
    private static final String UNMAPPABLE = "☃";

    /** A 16x2 raster with a dot in each position a mirrored or reordered copy would move. */
    private static final byte[] LOGO_DOTS = {(byte) 0x80, 0x01, 0x00, (byte) 0xFF};

    @Test
    void writeFixtures() throws Exception {
        String fixturesOut = System.getProperty("fixtures.out");
        Assumptions.assumeTrue(fixturesOut != null, "set -Dfixtures.out to write the fixtures");
        String tablesOut = System.getProperty("tables.out");
        assertNotNull(tablesOut, "set -Dtables.out alongside -Dfixtures.out");

        Path directory = Path.of(fixturesOut);
        Files.createDirectories(directory);

        write(Path.of(tablesOut), tables());

        JsonArray ir = irRenderCases();
        assertTrue(ir.size() >= 60, "ir_render corpus has only " + ir.size() + " cases");
        write(directory.resolve("ir_render.json"), PRETTY.toJson(ir) + "\n");

        JsonArray compile = compileCases();
        write(directory.resolve("compile.json"), PRETTY.toJson(compile) + "\n");

        JsonArray testPages = testPageCases();
        assertEquals(39, testPages.size());
        write(directory.resolve("test_page.json"), PRETTY.toJson(testPages) + "\n");

        for (JsonArray cases : List.of(ir, compile, testPages)) {
            requireUniqueNamesAndJobStart(cases);
        }
        System.out.println("ir_render.json: " + ir.size() + " cases, compile.json: " + compile.size()
                + " cases, test_page.json: " + testPages.size() + " cases");
    }

    // -------------------------------------------------------------------------
    // Codepage tables
    // -------------------------------------------------------------------------

    private static String tables() {
        Codepage[] all = Codepage.values();
        assertEquals(13, all.length, "the Rust Codepage enum names exactly thirteen tables");

        StringBuilder out = new StringBuilder();
        out.append("//! Unicode to printer byte tables for every codepage, generated from the JDK charsets.\n");
        out.append("//! Do not edit by hand.\n");
        out.append("//!\n");
        out.append("//! Each table holds every BMP code unit outside the surrogate range that the charset can\n");
        out.append("//! encode, with the single byte it encodes to, sorted by code unit for binary search.\n");
        out.append("\n");
        out.append("use crate::enums::Codepage;\n");

        for (Codepage codepage : all) {
            out.append("\n");
            out.append("pub static ").append(codepage.name()).append(": &[(u16, u8)] = &[\n");
            CharsetEncoder encoder = codepage.charset().newEncoder();
            int entries = 0;
            for (int unit = 0; unit <= 0xFFFF; unit++) {
                char character = (char) unit;
                if (Character.isSurrogate(character) || !encoder.canEncode(character)) {
                    continue;
                }
                byte[] encoded = String.valueOf(character).getBytes(codepage.charset());
                assertEquals(1, encoded.length, codepage + " encodes U+" + Integer.toHexString(unit)
                        + " to more than one byte");
                out.append(String.format("    (0x%04X, 0x%02X),\n", unit, encoded[0] & 0xFF));
                entries++;
            }
            out.append("];\n");
            assertTrue(entries >= 128, codepage + " maps only " + entries + " code units");
        }

        out.append("\n");
        out.append("/// Returns the table for a codepage.\n");
        out.append("pub fn table(cp: Codepage) -> &'static [(u16, u8)] {\n");
        out.append("    match cp {\n");
        for (Codepage codepage : all) {
            out.append("        Codepage::").append(rustVariant(codepage)).append(" => ")
                    .append(codepage.name()).append(",\n");
        }
        out.append("    }\n");
        out.append("}\n");

        String rendered = out.toString();
        assertTrue(rendered.contains("    (0x20AC, 0xD5),\n"), "CP858 should map the euro sign to 0xD5");
        return rendered;
    }

    private static String rustVariant(Codepage codepage) {
        return switch (codepage) {
            case CP437 -> "Cp437";
            case CP850 -> "Cp850";
            case CP852 -> "Cp852";
            case CP857 -> "Cp857";
            case CP858 -> "Cp858";
            case CP860 -> "Cp860";
            case CP863 -> "Cp863";
            case CP865 -> "Cp865";
            case CP866 -> "Cp866";
            case CP1250 -> "Cp1250";
            case CP1251 -> "Cp1251";
            case CP1252 -> "Cp1252";
            case ISO8859_7 -> "Iso8859_7";
        };
    }

    // -------------------------------------------------------------------------
    // ir_render.json
    // -------------------------------------------------------------------------

    private static JsonArray irRenderCases() throws Exception {
        List<IrCase> cases = new ArrayList<>();

        // Directives at their edge values.
        cases.add(ir("feed 1").line(directiveLine(feed(1))));
        cases.add(ir("feed 255").line(directiveLine(feed(255))));
        cases.add(ir("qr size 1").line(directiveLine(qr("https://natroutter.fi", 1))));
        cases.add(ir("qr size 16").line(directiveLine(qr("x", 16))));
        cases.add(ir("qr centered with braces and quotes in its content")
                .line(directiveLine("CENTER", qr("{\"order\":42}", 6))));
        cases.add(ir("qr right aligned").line(directiveLine("RIGHT", qr("ORDER-42", 4))));
        cases.add(ir("barcode UPCA eleven digits").line(directiveLine(barcode("UPCA", "03600029145"))));
        cases.add(ir("barcode UPCA twelve digits").line(directiveLine(barcode("UPCA", "036000291452"))));
        cases.add(ir("barcode UPCE six digits").line(directiveLine(barcode("UPCE", "123456"))));
        cases.add(ir("barcode UPCE eight digits").line(directiveLine(barcode("UPCE", "01234565"))));
        cases.add(ir("barcode EAN13").line(directiveLine(barcode("EAN13", "4006381333931"))));
        cases.add(ir("barcode EAN13 twelve digits").line(directiveLine(barcode("EAN13", "590123412345"))));
        cases.add(ir("barcode EAN8").line(directiveLine(barcode("EAN8", "96385074"))));
        cases.add(ir("barcode CODE39").line(directiveLine(barcode("CODE39", "FENPOS-42 $%+./"))));
        cases.add(ir("barcode ITF").line(directiveLine(barcode("ITF", "1234567890"))));
        cases.add(ir("barcode CODABAR").line(directiveLine(barcode("CODABAR", "A40156B"))));
        cases.add(ir("barcode CODE93").line(directiveLine(barcode("CODE93", "Code 93!"))));
        cases.add(ir("barcode CODE128").line(directiveLine(barcode("CODE128", "ORDER-42"))));
        cases.add(ir("barcode CODE128 doubles a brace").line(directiveLine(barcode("CODE128", "A{B"))));
        cases.add(ir("barcode CODE128 content that looks like a code set")
                .line(directiveLine(barcode("CODE128", "{Barcode"))));
        cases.add(ir("barcode CODE128 at the codec limit")
                .line(directiveLine(barcode("CODE128", "x".repeat(253)))));
        cases.add(ir("barcode centered").line(directiveLine("CENTER", barcode("EAN13", "4006381333931"))));
        cases.add(ir("barcode right aligned").line(directiveLine("RIGHT", barcode("CODE39", "ABC"))));
        cases.add(ir("pdf417 level 0 columns 1").line(directiveLine(pdf417("FENPOS TEST", 0, 1))));
        cases.add(ir("pdf417 level 8 columns 30").line(directiveLine(pdf417("FENPOS TEST", 8, 30))));
        cases.add(ir("pdf417 level 1 columns 3 centered").line(directiveLine("CENTER", pdf417("ORDER-42", 1, 3))));
        cases.add(ir("drawer pin 2").line(directiveLine(drawer(2))));
        cases.add(ir("drawer pin 5").line(directiveLine(drawer(5))));
        cases.add(ir("cut full").line(directiveLine(cut("FULL"))));
        cases.add(ir("cut partial").line(directiveLine(cut("PARTIAL"))));
        cases.add(ir("image inline").line(directiveLine(inlineImage(16, 2, LOGO_DOTS))));
        cases.add(ir("image inline with a width that is not a whole byte")
                .line(directiveLine(inlineImage(10, 3, pattern(2 * 3, 7)))));
        cases.add(ir("image inline wider than 255 bytes a row")
                .line(directiveLine("CENTER", inlineImage(2100, 2, pattern(263 * 2, 11)))));
        cases.add(ir("image ref").asset("logo", 16, 2, LOGO_DOTS)
                .line(directiveLine(refImage("logo", 16))));
        cases.add(ir("image ref centered and taller than 255 dots").asset("stamp", 8, 300, pattern(300, 3))
                .line(directiveLine("CENTER", refImage("stamp", 8))));
        cases.add(ir("image ref picks the width asked for")
                .asset("logo", 16, 2, LOGO_DOTS)
                .asset("logo", 24, 1, new byte[]{(byte) 0xAA, 0x55, (byte) 0xF0})
                .line(directiveLine("RIGHT", refImage("logo", 24))));

        // Directives that share a line with text or with each other.
        cases.add(ir("text then a cut on the same line").line(line("LEFT", List.of(span("Thanks")), cut("FULL"))));
        cases.add(ir("feed then cut on one line").line(directiveLine(feed(3), cut("PARTIAL"))));
        cases.add(ir("eight directives on one line").line(directiveLine(
                drawer(2), feed(1), qr("a", 3), barcode("CODE39", "A"), pdf417("b", 2, 2),
                inlineImage(8, 1, new byte[]{0x3C}), drawer(5), cut("FULL"))));
        cases.add(ir("drawer keeps the style in effect")
                .line(line("LEFT", List.of(bold("Before")), drawer(2)))
                .line(line("LEFT", List.of(bold("After")))));
        cases.add(ir("qr forgets the style in effect")
                .line(line("LEFT", List.of(bold("Before")), qr("x", 3)))
                .line(line("LEFT", List.of(bold("After")))));
        cases.add(ir("image forgets the style in effect").asset("logo", 16, 2, LOGO_DOTS)
                .line(line("LEFT", List.of(bold("Before")), refImage("logo", 16)))
                .line(line("LEFT", List.of(bold("After")))));

        // Every style field alone, then combined.
        cases.add(ir("style plain").line(line("LEFT", List.of(span("plain")))));
        cases.add(ir("style bold").line(line("LEFT", List.of(bold("bold")))));
        cases.add(ir("style underline 0").line(line("LEFT", List.of(styled("u0", false, 0, false, 1, 1, "A")))));
        cases.add(ir("style underline 1").line(line("LEFT", List.of(styled("u1", false, 1, false, 1, 1, "A")))));
        cases.add(ir("style underline 2").line(line("LEFT", List.of(styled("u2", false, 2, false, 1, 1, "A")))));
        cases.add(ir("style invert").line(line("LEFT", List.of(styled("inv", false, 0, true, 1, 1, "A")))));
        cases.add(ir("style size 1x1").line(line("LEFT", List.of(styled("s11", false, 0, false, 1, 1, "A")))));
        cases.add(ir("style size 2x2").line(line("LEFT", List.of(styled("s22", false, 0, false, 2, 2, "A")))));
        cases.add(ir("style size 8x8").line(line("LEFT", List.of(styled("s88", false, 0, false, 8, 8, "A")))));
        cases.add(ir("style size 1x8").line(line("LEFT", List.of(styled("s18", false, 0, false, 1, 8, "A")))));
        cases.add(ir("style size 8x1").line(line("LEFT", List.of(styled("s81", false, 0, false, 8, 1, "A")))));
        cases.add(ir("style size 3x5").line(line("LEFT", List.of(styled("s35", false, 0, false, 3, 5, "A")))));
        cases.add(ir("style font A").line(line("LEFT", List.of(styled("fa", false, 0, false, 1, 1, "A")))));
        cases.add(ir("style font B").line(line("LEFT", List.of(styled("fb", false, 0, false, 1, 1, "B")))));
        cases.add(ir("style everything at once")
                .line(line("RIGHT", List.of(styled("all", true, 2, true, 8, 8, "B")))));
        cases.add(ir("style bold underline 1 font B 2x1")
                .line(line("CENTER", List.of(styled("mix", true, 1, false, 2, 1, "B")))));

        // Alignments and linefeeds.
        cases.add(ir("align left").line(line("LEFT", List.of(span("left")))));
        cases.add(ir("align center").line(line("CENTER", List.of(span("center")))));
        cases.add(ir("align right").line(line("RIGHT", List.of(span("right")))));
        cases.add(ir("alignment change alone resends the style")
                .line(line("LEFT", List.of(span("a"))))
                .line(line("CENTER", List.of(span("b"))))
                .line(line("CENTER", List.of(span("c")))));
        cases.add(ir("linefeed LF").linefeed("LF").line(line("LEFT", List.of(span("one")))).line(line("LEFT", List.of(span("two")))));
        cases.add(ir("linefeed CRLF").linefeed("CRLF").line(line("LEFT", List.of(span("one")))).line(line("LEFT", List.of(span("two")))));
        cases.add(ir("linefeed NONE").linefeed("NONE").line(line("LEFT", List.of(span("one")))).line(line("LEFT", List.of(span("two")))));
        cases.add(ir("linefeed CRLF with a directive-only line")
                .linefeed("CRLF").line(line("LEFT", List.of(span("x")))).line(directiveLine(cut("FULL"))));

        // Styles that change mid-line, and a feed after styled text.
        cases.add(ir("style change mid-line").line(line("LEFT", List.of(
                span("plain "), bold("bold"), span(" plain again")))));
        cases.add(ir("same style across spans and lines sends one preamble")
                .line(line("LEFT", List.of(bold("one"), bold(" two"))))
                .line(line("LEFT", List.of(bold("three")))));
        cases.add(ir("every span a different style").line(line("CENTER", List.of(
                styled("a", true, 0, false, 1, 1, "A"),
                styled("b", false, 1, false, 1, 1, "A"),
                styled("c", false, 2, true, 1, 1, "A"),
                styled("d", false, 0, false, 2, 3, "B"),
                span("e")))));
        cases.add(ir("feed after styled text")
                .line(line("LEFT", List.of(bold("Total"))))
                .line(directiveLine(feed(2)))
                .line(line("LEFT", List.of(bold("Thanks")))));
        cases.add(ir("feed on a styled line")
                .line(line("LEFT", List.of(styled("Big", true, 0, false, 2, 2, "A")), feed(1)))
                .line(line("LEFT", List.of(styled("Big", true, 0, false, 2, 2, "A")))));

        // Text in every codepage.
        for (Codepage codepage : Codepage.values()) {
            cases.add(ir("text in " + codepage.name()).codepage(codepage)
                    .line(line("LEFT", List.of(span(LATIN_SAMPLE))))
                    .line(line("LEFT", List.of(span(nativeSample(codepage) + " " + UNMAPPABLE)))));
        }
        cases.add(ir("a character outside the BMP in CP858").line(line("LEFT", List.of(span("a😀b")))));
        cases.add(ir("ASCII punctuation the codec allows").line(line("LEFT", List.of(
                span("{}[]<>\\\"'`~!@#$%^&*()_+-=|;:,./? ")))));
        cases.add(ir("text exactly as wide as the paper")
                .columns(42).line(line("LEFT", List.of(span("0123456789".repeat(4) + "ab")))));
        cases.add(ir("text wider than the paper is not wrapped here")
                .columns(32).line(line("LEFT", List.of(span("x".repeat(40))))));

        // Empty and directive-only lines.
        cases.add(ir("an empty line").line(line("LEFT", List.of())));
        cases.add(ir("an empty span").line(line("LEFT", List.of(span("")))));
        cases.add(ir("an empty line between text")
                .line(line("LEFT", List.of(span("above"))))
                .line(line("LEFT", List.of()))
                .line(line("LEFT", List.of(span("below")))));
        cases.add(ir("a directive-only line after text")
                .line(line("LEFT", List.of(span("text"))))
                .line(directiveLine(cut("FULL"))));
        cases.add(ir("a job with no lines"));

        // A typical receipt, as a server would compile it.
        cases.add(ir("a receipt").columns(42).asset("logo", 16, 2, LOGO_DOTS)
                .line(directiveLine("CENTER", refImage("logo", 16)))
                .line(line("CENTER", List.of(styled("FenPOS Cafe", true, 0, false, 2, 2, "A"))))
                .line(line("LEFT", List.of(span("=".repeat(42)))))
                .line(line("LEFT", List.of(span("Kahvi" + " ".repeat(31) + "2,50 €"))))
                .line(line("LEFT", List.of(span("Pulla" + ".".repeat(31) + "3,20 €"))))
                .line(line("LEFT", List.of(bold("Yhteensä"), bold(" ".repeat(28)), bold("5,70 €"))))
                .line(line("CENTER", List.of(span("Kiitos käynnistä!")), qr("https://natroutter.fi/r/42", 6)))
                .line(directiveLine(drawer(2), feed(3), cut("PARTIAL"))));

        // Refusals.
        cases.add(ir("error: an image ref that was never synced").fails()
                .line(directiveLine(refImage("stamp", 16))));
        cases.add(ir("error: an image ref at a width that was not synced").fails()
                .asset("logo", 16, 2, LOGO_DOTS)
                .line(directiveLine(refImage("logo", 24))));
        cases.add(ir("error: ITF with an odd digit count").fails()
                .line(directiveLine(barcode("ITF", "12345"))));
        cases.add(ir("error: EAN13 with letters").fails()
                .line(directiveLine(barcode("EAN13", "ABCDEFGHIJKLM"))));
        cases.add(ir("error: UPCA too short").fails()
                .line(directiveLine(barcode("UPCA", "12"))));
        cases.add(ir("error: CODE39 in lower case").fails()
                .line(directiveLine(barcode("CODE39", "abc"))));
        cases.add(ir("error: CODABAR without start and stop characters").fails()
                .line(directiveLine(barcode("CODABAR", "123"))));
        cases.add(ir("error: CODE93 outside ASCII").fails()
                .line(directiveLine(barcode("CODE93", "é"))));
        cases.add(ir("error: CODE128 that overflows its length byte once escaped").fails()
                .line(directiveLine(barcode("CODE128", "{".repeat(127)))));
        cases.add(ir("error: a refusal after printable lines still fails the job").fails()
                .line(line("LEFT", List.of(span("printed first"))))
                .line(directiveLine(barcode("EAN8", "1"))));

        JsonArray out = new JsonArray();
        for (IrCase irCase : cases) {
            out.add(irCase.toFixture());
        }
        return out;
    }

    /** A short line in each table's own script, so the tables are exercised beyond Latin-1. */
    private static String nativeSample(Codepage codepage) {
        return switch (codepage) {
            case CP437 -> "½¼ ░▒▓ αßπ";
            case CP850 -> "ÀÉÎõü ¾ Ø";
            case CP852 -> "Łódź Čeština";
            case CP857 -> "ğış İŞ";
            case CP858 -> "Ææ Øø ¤";
            case CP860 -> "ãõ ÃÕ Ç";
            case CP863 -> "èêë Èàâ";
            case CP865 -> "Øø ¤ Ñ";
            case CP866 -> "Привет мир";
            case CP1250 -> "Łódź Šťúr";
            case CP1251 -> "Привет Ґґ";
            case CP1252 -> "„Smart“ – ™ œ";
            case ISO8859_7 -> "Γειά σου κόσμε";
        };
    }

    private static IrCase ir(String name) {
        return new IrCase(name);
    }

    /** One job.dispatch case and the device and synced images it renders against. */
    private static final class IrCase {

        private final String name;
        private int columns = 32;
        private Codepage codepage = Codepage.CP858;
        private String linefeed = "LF";
        private final List<Frames.AssetRaster> assets = new ArrayList<>();
        private final JsonArray lines = new JsonArray();
        private boolean shouldFail;

        private IrCase(String name) {
            this.name = name;
        }

        IrCase columns(int value) {
            columns = value;
            return this;
        }

        IrCase codepage(Codepage value) {
            codepage = value;
            return this;
        }

        IrCase linefeed(String value) {
            linefeed = value;
            return this;
        }

        IrCase asset(String assetName, int widthDots, int heightDots, byte[] packed) {
            assets.add(new Frames.AssetRaster(assetName, widthDots, heightDots, packed));
            return this;
        }

        IrCase line(JsonObject line) {
            lines.add(line);
            return this;
        }

        IrCase fails() {
            shouldFail = true;
            return this;
        }

        JsonObject toFixture() throws ProtocolException {
            JsonObject job = new JsonObject();
            job.addProperty("jobId", "j1");
            job.addProperty("device", DEVICE);
            job.addProperty("linefeed", linefeed);
            job.add("lines", lines);
            JsonObject frameObject = new JsonObject();
            frameObject.addProperty("type", "job.dispatch");
            frameObject.add("job", job);
            String frame = COMPACT.toJson(frameObject);

            // The codec is not where these cases are meant to fail, so a refusal there is a
            // mistake in the corpus and is thrown rather than recorded.
            Frames.ServerFrame parsed = new FrameCodec().read(frame);
            Frames.CompiledJob compiled = ((Frames.JobDispatch) parsed).job();

            DeviceRegistry registry = new DeviceRegistry();
            registry.applyRasters(assets);

            JsonObject expect = new JsonObject();
            try {
                CompiledJob rendered = IrRenderer.render(compiled, device(columns, codepage), registry);
                if (shouldFail) {
                    fail("ir case '" + name + "' was expected to fail and rendered");
                }
                expect.addProperty("hex", HEX.formatHex(rendered.payload()));
                expect.addProperty("lines", rendered.lines());
            } catch (ProtocolException e) {
                if (!shouldFail) {
                    fail("ir case '" + name + "' failed: " + e.getMessage());
                }
                expect.addProperty("error", e.getMessage());
            }

            JsonObject deviceObject = new JsonObject();
            deviceObject.addProperty("columns", columns);
            deviceObject.addProperty("codepage", codepage.name());

            JsonArray assetArray = new JsonArray();
            for (Frames.AssetRaster asset : assets) {
                JsonObject assetObject = new JsonObject();
                assetObject.addProperty("name", asset.name());
                assetObject.addProperty("widthDots", asset.widthDots());
                assetObject.addProperty("heightDots", asset.heightDots());
                assetObject.addProperty("data", Base64.getEncoder().encodeToString(asset.packed()));
                assetArray.add(assetObject);
            }

            JsonObject fixture = new JsonObject();
            fixture.addProperty("name", name);
            fixture.add("device", deviceObject);
            fixture.add("assets", assetArray);
            fixture.addProperty("frame", frame);
            fixture.add("expect", expect);
            return fixture;
        }
    }

    private static JsonObject span(String text) {
        return styled(text, false, 0, false, 1, 1, "A");
    }

    private static JsonObject bold(String text) {
        return styled(text, true, 0, false, 1, 1, "A");
    }

    private static JsonObject styled(String text, boolean bold, int underline, boolean invert,
                                     int widthMult, int heightMult, String font) {
        JsonObject span = new JsonObject();
        span.addProperty("text", text);
        span.addProperty("bold", bold);
        span.addProperty("underline", underline);
        span.addProperty("invert", invert);
        span.addProperty("widthMult", widthMult);
        span.addProperty("heightMult", heightMult);
        span.addProperty("font", font);
        return span;
    }

    private static JsonObject line(String align, List<JsonObject> spans, JsonObject... directives) {
        JsonObject line = new JsonObject();
        line.addProperty("align", align);
        JsonArray spanArray = new JsonArray();
        spans.forEach(spanArray::add);
        line.add("spans", spanArray);
        JsonArray directiveArray = new JsonArray();
        for (JsonObject directive : directives) {
            directiveArray.add(directive);
        }
        line.add("directives", directiveArray);
        return line;
    }

    private static JsonObject directiveLine(JsonObject... directives) {
        return line("LEFT", List.of(), directives);
    }

    private static JsonObject directiveLine(String align, JsonObject... directives) {
        return line(align, List.of(), directives);
    }

    private static JsonObject directive(String type) {
        JsonObject directive = new JsonObject();
        directive.addProperty("type", type);
        return directive;
    }

    private static JsonObject feed(int lines) {
        JsonObject directive = directive("FEED");
        directive.addProperty("lines", lines);
        return directive;
    }

    private static JsonObject cut(String mode) {
        JsonObject directive = directive("CUT");
        directive.addProperty("mode", mode);
        return directive;
    }

    private static JsonObject qr(String content, int size) {
        JsonObject directive = directive("QR");
        directive.addProperty("content", content);
        directive.addProperty("size", size);
        return directive;
    }

    private static JsonObject barcode(String system, String content) {
        JsonObject directive = directive("BARCODE");
        directive.addProperty("system", system);
        directive.addProperty("content", content);
        return directive;
    }

    private static JsonObject pdf417(String content, int errorLevel, int columns) {
        JsonObject directive = directive("PDF417");
        directive.addProperty("content", content);
        directive.addProperty("errorLevel", errorLevel);
        directive.addProperty("columns", columns);
        return directive;
    }

    private static JsonObject drawer(int pin) {
        JsonObject directive = directive("DRAWER");
        directive.addProperty("pin", pin);
        return directive;
    }

    private static JsonObject refImage(String ref, int widthDots) {
        JsonObject source = new JsonObject();
        source.addProperty("kind", "REF");
        source.addProperty("ref", ref);
        source.addProperty("widthDots", widthDots);
        JsonObject directive = directive("IMAGE");
        directive.add("source", source);
        return directive;
    }

    private static JsonObject inlineImage(int widthDots, int heightDots, byte[] packed) {
        assertEquals(((widthDots + 7) / 8) * heightDots, packed.length, "inline raster size");
        JsonObject source = new JsonObject();
        source.addProperty("kind", "INLINE");
        source.addProperty("widthDots", widthDots);
        source.addProperty("heightDots", heightDots);
        source.addProperty("data", Base64.getEncoder().encodeToString(packed));
        JsonObject directive = directive("IMAGE");
        directive.add("source", source);
        return directive;
    }

    /** Deterministic dots that are neither blank nor uniform, so a misplaced byte shows. */
    private static byte[] pattern(int length, int seed) {
        byte[] bytes = new byte[length];
        for (int index = 0; index < length; index++) {
            bytes[index] = (byte) (index * 37 + seed);
        }
        return bytes;
    }

    // -------------------------------------------------------------------------
    // compile.json
    // -------------------------------------------------------------------------

    private static JsonArray compileCases() throws IOException {
        JsonArray out = new JsonArray();

        for (JsonObject parity : parityCases()) {
            boolean refused = parity.has("refusal") && !parity.get("refusal").isJsonNull();
            if (refused) {
                continue;
            }
            out.add(compile("parity: " + parity.get("name").getAsString(),
                    parity.get("markup").getAsString(), 32, Codepage.CP858, null, null, Outcome.EITHER));
        }

        String receipt = String.join("\n",
                "<align to=center><image>fenpos</image></align>",
                "<align to=center><size width=2 height=2><bold>FenPOS Cafe</bold></size></align>",
                "<align to=center>Mannerheimintie 1, Helsinki</align>",
                "<hr>",
                "Kahvi<fill>2,50 €",
                "Pulla<fill char=.>3,20 €",
                "<underline>Voileipä kinkulla ja juustolla</underline><fill>6,90 €",
                "<hr char=->",
                "<bold>Yhteensä<fill>12,60 €</bold>",
                "",
                "Kiitos käynnistä! Tämä kuitti on pitkä rivi, joka rivitetään paperin leveyteen.",
                "<nowrap>Tätä riviä ei rivitetä, vaikka se on paperia leveämpi kaikilla leveyksillä.</nowrap>",
                "<align to=center><qr>https://natroutter.fi/r/42</qr></align>",
                "<align to=center><barcode type=EAN13>4006381333931</barcode></align>",
                "<feed lines=3>",
                "<cut mode=partial>");
        for (int columns : new int[] {32, 42, 48}) {
            out.add(compile("receipt at " + columns + " columns", receipt, columns, Codepage.CP858,
                    null, null, Outcome.SUCCESS));
        }
        out.add(compile("receipt with CRLF", receipt, 42, Codepage.CP858, "CRLF", null, Outcome.SUCCESS));
        out.add(compile("receipt with no linefeed", receipt, 42, Codepage.CP858, "NONE", null, Outcome.SUCCESS));
        out.add(compile("receipt in CP437 without the euro sign", receipt.replace("€", "EUR"), 42,
                Codepage.CP437, null, null, Outcome.SUCCESS));

        out.add(compile("wrap aé😀b at 2 columns", "aé😀b", 2, Codepage.CP858, null, null, Outcome.EITHER));
        out.add(compile("wrap aébcd ef at 2 columns", "aébcd ef", 2, Codepage.CP858, null, null, Outcome.SUCCESS));
        out.add(compile("wrap a wide span at 5 columns", "<size width=2>abc def</size> g", 5, Codepage.CP858,
                null, null, Outcome.SUCCESS));
        out.add(compile("wrap a long word at 4 columns", "abcdefghij kl", 4, Codepage.CP858, null, null,
                Outcome.SUCCESS));
        out.add(compile("fill with two fills shares the slack", "a<fill>b<fill>c", 10, Codepage.CP858,
                null, null, Outcome.SUCCESS));
        out.add(compile("fill in a wide span", "<size width=2>a<fill char=*>b</size>", 11, Codepage.CP858,
                null, null, Outcome.SUCCESS));

        // One input per error code the compile path can report.
        out.add(compile("error invalid_json: not JSON", null, 32, Codepage.CP858, null,
                "{\"data\": [", Outcome.FAILURE));
        out.add(compile("error invalid_json: not an object", null, 32, Codepage.CP858, null,
                "[1,2,3]", Outcome.FAILURE));
        out.add(compile("error unknown_field: wrap", null, 32, Codepage.CP858, null,
                "{\"data\":\"x\",\"wrap\":false}", Outcome.FAILURE));
        out.add(compile("error unknown_field: misspelled", null, 32, Codepage.CP858, null,
                "{\"data\":\"x\",\"linefeeed\":\"LF\"}", Outcome.FAILURE));
        out.add(compile("error missing_field: no data", null, 32, Codepage.CP858, null,
                "{}", Outcome.FAILURE));
        out.add(compile("error missing_field: null data", null, 32, Codepage.CP858, null,
                "{\"data\":null}", Outcome.FAILURE));
        out.add(compile("error invalid_type: data as an array", null, 32, Codepage.CP858, null,
                "{\"data\":[\"one line\"]}", Outcome.FAILURE));
        out.add(compile("error invalid_type: data as a number", null, 32, Codepage.CP858, null,
                "{\"data\":42}", Outcome.FAILURE));
        out.add(compile("error invalid_type: linefeed as a number", null, 32, Codepage.CP858, null,
                "{\"data\":\"x\",\"linefeed\":5}", Outcome.FAILURE));
        out.add(compile("error invalid_linefeed", "x", 32, Codepage.CP858, "CR", null, Outcome.FAILURE));
        out.add(compile("error line_too_long", "ok\n" + "a".repeat(257), 32, Codepage.CP858, null, null,
                Outcome.FAILURE));
        out.add(compile("error text_too_large", String.join("\n", nCopies("a".repeat(253), 65)), 32,
                Codepage.CP858, null, null, Outcome.FAILURE));
        out.add(compile("error too_many_output_lines", String.join("\n", nCopies("x", 301)), 32,
                Codepage.CP858, null, null, Outcome.FAILURE));
        out.add(compile("error unsupported_character", "ok\nHello " + UNMAPPABLE, 32, Codepage.CP858, null,
                null, Outcome.FAILURE));
        out.add(compile("error unsupported_character outside the BMP", "Hello 😎", 32, Codepage.CP858, null,
                null, Outcome.FAILURE));
        out.add(compile("error unsupported_character: no euro in CP437", "5 €", 32, Codepage.CP437, null,
                null, Outcome.FAILURE));
        out.add(compile("error invalid_tag_argument: ITF with an odd digit count",
                "<barcode type=ITF>12345</barcode>", 32, Codepage.CP858, null, null, Outcome.FAILURE));
        out.add(compile("error unknown_tag", "ok\na <blink>b</blink>", 32, Codepage.CP858, null, null,
                Outcome.FAILURE));
        out.add(compile("error control_character", "a\tb", 32, Codepage.CP858, null, null, Outcome.FAILURE));
        out.add(compile("error an image this agent does not hold", "<image>logo</image>", 32, Codepage.CP858,
                null, null, Outcome.FAILURE));
        out.add(compile("error the bundled logo at a width it was not bundled at", "<image width=50>fenpos</image>",
                32, Codepage.CP858, null, null, Outcome.FAILURE));

        // Markup refusals reach the caller under the parser's own code, so each one is pinned too.
        out.add(compileError("error unclosed_tag", "<bold>a", "unclosed_tag"));
        out.add(compileError("error unexpected_close_tag", "a</bold>", "unexpected_close_tag"));
        out.add(compileError("error invalid_align_scope", "a<align to=center>b</align>", "invalid_align_scope"));
        out.add(compileError("error invalid_wrap_scope", "a<wrap>b</wrap>", "invalid_wrap_scope"));
        out.add(compileError("error invalid_rule_scope", "a<hr>", "invalid_rule_scope"));
        out.add(compileError("error invalid_block_scope", "a<qr>x</qr>", "invalid_block_scope"));
        out.add(compileError("error unknown_attribute", "<bold x=1>a</bold>", "unknown_attribute"));
        out.add(compileError("error invalid_attribute", "<feed lines=0>", "invalid_attribute"));

        return out;
    }

    /** A failing case at 32 columns in CP858 whose code is checked, so it cannot drift to another error. */
    private static JsonObject compileError(String name, String markup, String code) {
        JsonObject fixture = compile(name, markup, 32, Codepage.CP858, null, null, Outcome.FAILURE);
        assertEquals(code, fixture.getAsJsonObject("expect").getAsJsonObject("error").get("code").getAsString(),
                "compile case '" + name + "' failed with the wrong code");
        return fixture;
    }

    private enum Outcome { SUCCESS, FAILURE, EITHER }

    /**
     * Compiles one input and records the result.
     *
     * @param markup  the {@code data} string, or null when {@code rawBody} is sent instead
     * @param rawBody a body sent verbatim, for the cases about the body's own shape
     */
    private static JsonObject compile(String name, String markup, int columns, Codepage codepage,
                                      String linefeed, String rawBody, Outcome outcome) {
        String body;
        if (rawBody != null) {
            body = rawBody;
        } else {
            JsonObject request = new JsonObject();
            request.addProperty("data", markup);
            if (linefeed != null) {
                request.addProperty("linefeed", linefeed);
            }
            body = COMPACT.toJson(request);
        }

        Device device = device(columns, codepage);
        ImageResolver images = PrintImages.forDevice(device, new DeviceRegistry());

        JsonObject expect = new JsonObject();
        try {
            CompiledJob job = PrintCompiler.compile(body, device, images);
            if (outcome == Outcome.FAILURE) {
                fail("compile case '" + name + "' was expected to fail and compiled");
            }
            expect.addProperty("hex", HEX.formatHex(job.payload()));
            expect.addProperty("lines", job.lines());
        } catch (PrintRequestException e) {
            if (outcome == Outcome.SUCCESS) {
                fail("compile case '" + name + "' failed: " + e.apiCode() + ": " + e.getMessage());
            }
            JsonObject error = new JsonObject();
            error.addProperty("code", e.apiCode());
            error.addProperty("message", e.getMessage());
            expect.add("error", error);
        }

        JsonObject fixture = new JsonObject();
        fixture.addProperty("name", name);
        fixture.add("markup", markup == null ? JsonNull.INSTANCE : new JsonPrimitive(markup));
        fixture.addProperty("columns", columns);
        fixture.addProperty("codepage", codepage.name());
        if (linefeed != null) {
            fixture.addProperty("linefeed", linefeed);
        }
        fixture.addProperty("body", body);
        fixture.add("expect", expect);
        return fixture;
    }

    private static List<JsonObject> parityCases() throws IOException {
        try (InputStream stream = RustFixtureDump.class.getResourceAsStream("/markup/parity-cases.json")) {
            assertNotNull(stream, "parity-cases.json is on the test classpath");
            JsonArray array = JsonParser.parseReader(new InputStreamReader(stream, StandardCharsets.UTF_8))
                    .getAsJsonArray();
            List<JsonObject> cases = new ArrayList<>();
            for (JsonElement element : array) {
                cases.add(element.getAsJsonObject());
            }
            return cases;
        }
    }

    private static List<String> nCopies(String value, int count) {
        return Collections.nCopies(count, value);
    }

    // -------------------------------------------------------------------------
    // test_page.json
    // -------------------------------------------------------------------------

    private static JsonArray testPageCases() throws PrintRequestException {
        JsonArray out = new JsonArray();
        for (Codepage codepage : Codepage.values()) {
            for (int columns : new int[] {32, 42, 48}) {
                Device device = device(columns, codepage);
                ImageResolver images = PrintImages.forDevice(device, new DeviceRegistry());
                CompiledJob job = PrintCompiler.compile(TestPage.bodyFor(device, images), device, images);

                JsonObject fixture = new JsonObject();
                fixture.addProperty("codepage", codepage.name());
                fixture.addProperty("columns", columns);
                fixture.addProperty("device", DEVICE);
                fixture.addProperty("hex", HEX.formatHex(job.payload()));
                out.add(fixture);
            }
        }
        return out;
    }

    // -------------------------------------------------------------------------
    // Shared
    // -------------------------------------------------------------------------

    /** A device as a {@code config.sync} would leave it, varying only in what the fixtures record. */
    private static Device device(int columns, Codepage codepage) {
        return Device.from(new Frames.DeviceConfig(
                DEVICE, "COM3", 19200, 8, 1, Parity.NONE, FlowControl.NONE,
                5000, false, false, 5, columns, codepage, false, 10));
    }

    private static void requireUniqueNamesAndJobStart(JsonArray cases) {
        Set<String> names = new HashSet<>();
        for (JsonElement element : cases) {
            JsonObject fixture = element.getAsJsonObject();
            if (fixture.has("name")) {
                String name = fixture.get("name").getAsString();
                assertTrue(names.add(name), "duplicate case name '" + name + "'");
            }
            JsonObject expect = fixture.has("expect") ? fixture.getAsJsonObject("expect") : fixture;
            if (expect.has("hex")) {
                assertTrue(expect.get("hex").getAsString().startsWith("1b40"),
                        "a payload does not start with ESC @");
            }
        }
    }

    private static void write(Path path, String content) throws IOException {
        Path parent = path.toAbsolutePath().getParent();
        if (parent != null) {
            Files.createDirectories(parent);
        }
        Files.writeString(path, content, StandardCharsets.UTF_8);
        System.out.println("wrote " + path.toAbsolutePath().normalize());
    }
}
