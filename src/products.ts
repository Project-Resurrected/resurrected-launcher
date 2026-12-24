import { SUBTITLE_SRC, type HeroProductId } from "./art";
// Short names and "About <product>" pages, also bundled by Rust (`app::news`).
import TABLE from "./products.json";

/** A product as the sidebar and product page show it. Display copy is provisional (GLOSSARY.md). */
export interface Product {
  /** The catalog's product id. */
  id: string;
  hero: HeroProductId;
  /** Display name, in the sidebar and dialogs. */
  name: string;
  /** Short name for buttons, Settings and Patch Notes titles ("PD2R"). */
  short: string;
  /** Ribbon tag above the title; "Coming soon" until the catalog offers a release. */
  ribbon: string;
  /** The rest of the logo lockup: a line above the Diablo II: Resurrected logo (PD2R), or art below it. */
  wordmark: { above?: string; below?: string };
  /** The hero title: always exactly these two lines. */
  title: [string, string];
  description: string;
}

/** In the spec's sidebar order. */
export const PRODUCTS: readonly Product[] = [
  {
    id: "pd2r",
    hero: "pd2r",
    name: "Project Diablo 2: Resurrected",
    short: TABLE["pd2r"].short,
    wordmark: { above: "Project" },
    ribbon: "Playable alpha",
    title: ["The game you know.", "A world reborn."],
    description: "The Project Diablo 2 experience, rebuilt on Diablo II: Resurrected.",
  },
  {
    id: "project-09",
    hero: "09",
    name: "Resurrected 09",
    short: TABLE["project-09"].short,
    wordmark: { below: SUBTITLE_SRC["09"] },
    ribbon: "Patch 1.09d",
    title: ["An earlier era.", "A world revisited."],
    description: "Lord of Destruction as it played in 1.09d, with D2R's graphics, sound and interface.",
  },
  {
    id: "project-classic",
    hero: "classic",
    name: "Resurrected Classic",
    short: TABLE["project-classic"].short,
    wordmark: { below: SUBTITLE_SRC.classic },
    ribbon: "Patch 1.06b",
    title: ["Before the expansion.", "Where it began."],
    description: "Diablo II as it played in 1.06b: five classes, four acts and no expansion.",
  },
];

export const DEFAULT_PRODUCT_ID = "pd2r";

export function productById(id: string): Product | undefined {
  return PRODUCTS.find((p) => p.id === id);
}
