/**
 * Every skin's words against what they stand on, worked out from the stylesheets.
 *
 * The browser is not needed for it: a skin is a list of `--l-*` / `--d-*` pairs, and
 * what the panel lays its words on is one of its surfaces, plain or with a tint of 10
 * to 20 percent. Before src/styles/readable.css the chosen row of the menu had 1.3 : 1
 * in Windows 98, a badge 1.9 : 1 in the light Spotify and the word "Off" 1.6 : 1.
 */
import fs from "node:fs";
import path from "node:path";
import { describe, expect, it } from "vitest";

const ROOT = path.resolve(__dirname, "..");
const read = (file: string) => fs.readFileSync(path.join(ROOT, file), "utf8");

type Mode = "l" | "d";
type Pairs = Record<string, string>;
type Lab = [number, number, number];
interface Colour {
  lab: Lab;
  alpha: number;
}

/** The top-level rules of a stylesheet: what is inside `@media` and `@layer` is left out. */
function rules(css: string): { selectors: string[]; body: string }[] {
  const text = css.replace(/\/\*[\s\S]*?\*\//g, "");
  const found = [];
  let depth = 0;
  let from = 0;
  let head = "";
  for (let i = 0; i < text.length; i++) {
    if (text[i] === "{" && depth++ === 0) {
      head = text.slice(from, i).trim();
      from = i + 1;
    } else if (text[i] === "}" && --depth === 0) {
      if (!head.startsWith("@")) found.push({ selectors: head.split(",").map((s) => s.trim()), body: text.slice(from, i) });
      from = i + 1;
    } else if (text[i] === ";" && depth === 0) {
      from = i + 1;
    }
  }
  return found;
}

const skins: Record<string, Record<Mode, Pairs>> = {};
const everySkin: Record<Mode, Pairs> = { l: {}, d: {} };
for (const file of ["app/globals.css", "src/styles/graphite.css", "src/styles/readable.css"]) {
  for (const { selectors, body } of rules(read(file))) {
    const pairs = [...body.matchAll(/--([ld])-([a-z0-9-]+):\s*([^;]+);/g)] as unknown as [string, Mode, string, string][];
    for (const selector of selectors) {
      const theme = /^\[data-theme="([a-z0-9]+)"\]$/.exec(selector)?.[1];
      const into = theme ? (skins[theme] ??= { l: {}, d: {} }) : selector === ":root" ? everySkin : null;
      if (into) for (const [, mode, name, value] of pairs) into[mode][name] = value.trim();
    }
  }
}
// The old id of upstream's look, a second selector of the same block.
delete skins.modern;

const toLinear = (v: number) => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4);
const toGamma = (v: number) => {
  const c = Math.min(1, Math.max(0, v));
  return c <= 0.0031308 ? c * 12.92 : 1.055 * c ** (1 / 2.4) - 0.055;
};
/** OKLab to sRGB, each channel from 0 to 1. */
function srgb([L, a, b]: Lab): Lab {
  const l = (L + 0.3963377774 * a + 0.2158037573 * b) ** 3;
  const m = (L - 0.1055613458 * a - 0.0638541728 * b) ** 3;
  const s = (L - 0.0894841775 * a - 1.291485548 * b) ** 3;
  return [
    toGamma(4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s),
    toGamma(-1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s),
    toGamma(-0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s),
  ];
}
function oklab(rgb: number[]): Lab {
  const [r, g, b] = rgb.map(toLinear);
  const l = Math.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b);
  const m = Math.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b);
  const s = Math.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);
  return [
    0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s,
    1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s,
    0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s,
  ];
}
const mix = (x: Lab, y: Lab, share: number) => x.map((v, i) => v * share + y[i] * (1 - share)) as Lab;

/** A value as the skins write it: `#rrggbb`, `oklch()`, one of its own pairs, or two of them mixed. */
function colour(value: string, skin: string): Colour {
  const hex = /^#([0-9a-f]{6})$/i.exec(value);
  if (hex) {
    const n = parseInt(hex[1], 16);
    return { lab: oklab([n >> 16, (n >> 8) & 255, n & 255].map((v) => v / 255)), alpha: 1 };
  }
  const lch = /^oklch\(\s*([\d.]+)(%?)\s+([\d.]+)\s+([\d.]+)\s*(?:\/\s*([\d.]+)(%?))?\s*\)$/.exec(value);
  if (lch) {
    const hue = (Number(lch[4]) * Math.PI) / 180;
    const chroma = Number(lch[3]);
    return {
      lab: [Number(lch[1]) / (lch[2] ? 100 : 1), chroma * Math.cos(hue), chroma * Math.sin(hue)],
      alpha: lch[5] ? Number(lch[5]) / (lch[6] ? 100 : 1) : 1,
    };
  }
  const own = /^var\(--([ld])-([a-z0-9-]+)\)$/.exec(value);
  if (own) return token(skin, own[1] as Mode, own[2]);
  const mixed = /^color-mix\(in oklab, (var\([^)]*\)) (\d+)%, (var\([^)]*\))\)$/.exec(value);
  if (mixed) return { lab: mix(colour(mixed[1], skin).lab, colour(mixed[3], skin).lab, Number(mixed[2]) / 100), alpha: 1 };
  throw new Error(`a colour this test cannot read: ${value}`);
}
function token(skin: string, mode: Mode, name: string): Colour {
  const value = skins[skin][mode][name] ?? everySkin[mode][name];
  if (!value) throw new Error(`${skin} has no --${mode}-${name}`);
  return colour(value, skin);
}

const over = (top: Lab, alpha: number, under: Lab) => top.map((v, i) => v * alpha + under[i] * (1 - alpha)) as Lab;
const luminance = (rgb: Lab) => {
  const [r, g, b] = rgb.map(toLinear);
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
};
function contrast(x: Lab, y: Lab): number {
  const [a, b] = [luminance(x), luminance(y)];
  return (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
}
/** A surface of the skin as it is seen: its own colour over the page. */
function surface(skin: string, mode: Mode, name: string): Lab {
  const page = srgb(token(skin, mode, "background").lab);
  const own = token(skin, mode, name);
  return over(srgb(own.lab), own.alpha, page);
}

/** Tailwind's own 500 shades: what the tints under coloured words are made of. */
const shades = Object.fromEntries(
  [...read("node_modules/tailwindcss/theme.css").matchAll(/--color-([a-z]+)-500:\s*(oklch\([^)]*\));/g)].map((m) => [m[1], m[2]]),
);
const HUES = ["amber", "emerald", "fuchsia", "indigo", "orange", "red", "rose", "sky", "teal", "violet"];
const MODES: Mode[] = ["l", "d"];
const PLACES = ["background", "card", "popover"];

/** Every skin and mode in which `measure` finds less than small words need. */
function pale(measure: (skin: string, mode: Mode) => Record<string, number>): string[] {
  const low = [];
  for (const skin of Object.keys(skins))
    for (const mode of MODES)
      for (const [where, ratio] of Object.entries(measure(skin, mode)))
        if (ratio < 4.5) low.push(`${skin} ${mode === "l" ? "light" : "dark"}, ${where}: ${ratio.toFixed(2)}`);
  return low;
}

describe("every skin's words can be read", () => {
  it("knows all fifteen skins", () => {
    expect(Object.keys(skins).sort()).toEqual(
      ["cartoon", "deco", "default", "discord", "glass", "graphite", "grimoire", "mono", "nebula", "paper", "riso", "spotify", "synthwave", "terminal", "win98"],
    );
  });

  it("the muted colour, unthinned", () => {
    expect(
      pale((skin, mode) =>
        Object.fromEntries(
          [...PLACES, "muted"].map((place) => [place, contrast(srgb(token(skin, mode, "muted-foreground").lab), surface(skin, mode, place))]),
        ),
      ),
    ).toEqual([]);
  });

  it("the words on the accent colour", () => {
    expect(
      pale((skin, mode) => ({
        accent: contrast(srgb(token(skin, mode, "accent-foreground").lab), surface(skin, mode, "accent")),
      })),
    ).toEqual([]);
  });

  it("the main colour as a word, on the page and on its own tint", () => {
    expect(
      pale((skin, mode) => {
        const word = srgb(token(skin, mode, "primary-text").lab);
        const tint = srgb(token(skin, mode, "primary").lab);
        return Object.fromEntries(
          PLACES.flatMap((place) => {
            const plain = surface(skin, mode, place);
            return [
              [place, contrast(word, plain)],
              [`tint on ${place}`, contrast(word, over(tint, 0.15, plain))],
            ];
          }),
        );
      }),
    ).toEqual([]);
  });

  // "Delete with everything in it" is a red button in a box with a red ground.
  it("the colour of deleting as a word, on its button and on that button in a red box", () => {
    expect(
      pale((skin, mode) => {
        const word = srgb(token(skin, mode, "destructive-text").lab);
        const tint = srgb(token(skin, mode, "destructive").lab);
        const button = mode === "l" ? 0.1 : 0.2;
        return Object.fromEntries(
          PLACES.flatMap((place) => {
            const plain = surface(skin, mode, place);
            return [
              [place, contrast(word, plain)],
              [`button on ${place}`, contrast(word, over(tint, button, plain))],
              [`button in a box on ${place}`, contrast(word, over(tint, button, over(tint, 0.05, plain)))],
            ];
          }),
        );
      }),
    ).toEqual([]);
  });

  it.each(HUES)("a word in %s, on the page and on its own tint", (hue) => {
    expect(
      pale((skin, mode) => {
        const word = srgb(token(skin, mode, `${hue}-text`).lab);
        const tint = srgb(colour(shades[hue], skin).lab);
        return Object.fromEntries(
          PLACES.flatMap((place) => {
            const plain = surface(skin, mode, place);
            return [
              [place, contrast(word, plain)],
              [`tint on ${place}`, contrast(word, over(tint, 0.15, plain))],
            ];
          }),
        );
      }),
    ).toEqual([]);
  });
});

/** The sources the panel is built of. */
function sources(dir: string): string[] {
  return fs.readdirSync(path.join(ROOT, dir), { withFileTypes: true }).flatMap((entry) => {
    const at = path.join(dir, entry.name);
    if (entry.isDirectory()) return entry.name === "fixtures" ? [] : sources(at);
    return /\.tsx?$/.test(entry.name) ? [at] : [];
  });
}

describe("no component brings a colour of its own that a skin cannot answer for", () => {
  const css = read("src/styles/readable.css");
  const used = new Set(
    ["components", "src", "lib"]
      .flatMap(sources)
      .flatMap((file) => [...read(file).matchAll(/(?<![\w-])(?:[a-z[\]=-]+:)*text-([a-z]+)-(\d{2,3})(?![\w/])/g)])
      .map((m) => m[0]),
  );
  // Dark enough and light enough in every skin as they are.
  const FINE = ["text-slate-700", "dark:text-slate-300"];
  // The tick of a filled button, and it is the button that is measured.
  const TICK = ["text-emerald-300"];

  it("each class with a shade of its own has a rule", () => {
    expect(used.size).toBeGreaterThan(10);
    const without = [...used].filter((name) => !FINE.includes(name) && !TICK.includes(name)).filter((name) => !css.includes(`.${name.replace(/:/g, "\\:")}`));
    expect(without).toEqual([]);
  });
});
