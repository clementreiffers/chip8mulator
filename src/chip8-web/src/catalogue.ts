export type Profile = "chip8" | "chip48" | "modern" | "schip10" | "schip11" | "schipc" | "schip-modern" | "superchip" | "xochip";
export type Palette = [string, string, string, string];
export interface Game { name: string; source: string; url: string; profile: Profile; palette?: Palette; fullPalette?: FullPalette; cpuHz?: number; }

/** A full 16-colour palette, one colour per 4-bit plane combination. */
export type FullPalette = [string, string, string, string, string, string, string, string, string, string, string, string, string, string, string, string];

/**
 * Silicon8's fixed 16-colour palette, the colours Alien Inv8sion was
 * designed for. Source: Timendus/silicon8, `src/silicon8/cpu.go` — the
 * XO-CHIP palette registers `cpu.palette = [16]uint8{0x00, 0xFF, 0xB6,
 * 0x6D, 0xE0, 0x1C, 0x03, 0xFC, 0x80, 0x10, 0x02, 0x90, 0xE3, 0x1F,
 * 0x82, 0x12}` (RGB332) — decoded to RGB888 by `RenderToDisplayBuffer`
 * in `src/silicon8/display.go`. The game's own `octo-config.json`
 * colours (#996600/#FFCC00/#FF6600/#662200) are only Octo's two-plane
 * fallback and must not be used for indices 4-15.
 */
export const SILICON8_PALETTE: FullPalette = ["#000000", "#ffffff", "#a0a0a0", "#606060", "#ff0000", "#00ff00", "#0000ff", "#ffff00", "#800000", "#008000", "#0000a0", "#808000", "#ff00ff", "#00ffff", "#8000a0", "#0080a0"];

function fullPaletteFor(name: string): FullPalette | undefined {
  if (name === "Alien Inv8sion") return SILICON8_PALETTE;
  return undefined;
}

const SOURCES: Array<{ name: string; repository: string; revision: string; prefix: string; catalogue?: string }> = [
  { name: "CHIP-8 Archive — John Earnest", repository: "JohnEarnest/chip8Archive", revision: "master", prefix: "roms/", catalogue: "programs.json" },
  { name: "dmatlack/chip8", repository: "dmatlack/chip8", revision: "master", prefix: "roms/" },
];
type Catalogue = Record<string, { platform?: string; options?: { backgroundColor?: string; fillColor?: string; fillColor2?: string; blendColor?: string } }>;
type Tree = { tree: Array<{ type: string; path: string }> };

function title(path: string) { return path.split("/").pop()!.replace(/\.ch8$/i, "").replace(/[._-]+/g, " "); }
function profileFor(path: string, entry?: Catalogue[string]): Profile {
  const platform = entry?.platform?.toLowerCase();
  if (platform === "xochip") return "xochip";
  if (platform === "schip" || path.toLowerCase().includes("hires")) return "superchip";
  if (platform === "chip48") return "chip48";
  if (platform === "modern") return "modern";
  return "chip8";
}
// Alien Inv8sion renders its scene in software (about 115 000 instructions
// per game frame), so it looks frozen at the default 700 Hz. 200 kHz is the
// `tickrate` from the game's own octo-config.json; other games keep the
// default. Mirrors the native library's per-game `cpu_hz`.
function cpuHzFor(name: string): number | undefined {
  return name === "Alien Inv8sion" ? 200_000 : undefined;
}

function paletteFor(entry?: Catalogue[string]): Palette | undefined {
  const options = entry?.options;
  if (!options?.backgroundColor || !options.fillColor || !options.fillColor2 || !options.blendColor) return undefined;
  return [options.backgroundColor, options.fillColor, options.fillColor2, options.blendColor];
}

export async function fetchGames(): Promise<{ games: Game[]; errors: string[] }> {
  const results = await Promise.allSettled(SOURCES.map(async source => {
    const treeUrl = `https://api.github.com/repos/${source.repository}/git/trees/${source.revision}?recursive=1`;
    const [treeResponse, catalogueResponse] = await Promise.all([
      fetch(treeUrl), source.catalogue ? fetch(`https://raw.githubusercontent.com/${source.repository}/${source.revision}/${source.catalogue}`) : Promise.resolve(undefined),
    ]);
    if (!treeResponse.ok) throw new Error(`${source.name}: ${treeResponse.status}`);
    const tree = await treeResponse.json() as Tree;
    const catalogue = catalogueResponse?.ok ? await catalogueResponse.json() as Catalogue : {};
    return tree.tree.filter(entry => entry.type === "blob" && entry.path.startsWith(source.prefix) && entry.path.toLowerCase().endsWith(".ch8")).map(entry => {
      const name = title(entry.path); const catalogued = catalogue[name]; const profile = profileFor(entry.path, catalogued);
      return { name, source: source.name, profile, palette: profile === "xochip" ? paletteFor(catalogued) : undefined, fullPalette: fullPaletteFor(name), cpuHz: cpuHzFor(name), url: `https://raw.githubusercontent.com/${source.repository}/${source.revision}/${entry.path}` } satisfies Game;
    });
  }));
  const games = results.flatMap(result => result.status === "fulfilled" ? result.value : []);
  const errors = results.flatMap(result => result.status === "rejected" ? [String(result.reason)] : []);
  return { games: games.sort((a, b) => a.name.localeCompare(b.name) || a.source.localeCompare(b.source)), errors };
}
export const PROFILE_LABEL: Record<Profile, string> = { chip8: "CHIP-8", chip48: "CHIP-48", modern: "Modern", schip10: "Super-CHIP 1.0", schip11: "Super-CHIP 1.1", schipc: "SCHIPC", "schip-modern": "Super-CHIP moderne", superchip: "Super-CHIP", xochip: "XO-CHIP" };
