import insurgencyCover from "./assets/insurgency-cover.jpg";
import readyOrNotCover from "./assets/readyornot-cover.jpg";
import speciesCover from "./assets/species-cover.jpg";

export interface GameVisualMeta {
  cover: string;
  /** CSS object-position for the wide hero banner */
  bannerPosition: string;
  /** Optional multi-line display title for tall poster cards */
  tileLines?: [string, string];
}

export const GAME_ART: Record<string, GameVisualMeta> = {
  "insurgency-sandstorm": {
    cover: insurgencyCover,
    bannerPosition: "center 22%",
    tileLines: ["INSURGENCY:", "SANDSTORM"],
  },
  "ready-or-not": {
    cover: readyOrNotCover,
    bannerPosition: "center 20%",
  },
  "species-unknown": {
    cover: speciesCover,
    bannerPosition: "center 22%",
    tileLines: ["SPECIES:", "UNKNOWN"],
  },
};

export function getGameVisual(gameId: string): GameVisualMeta | null {
  return GAME_ART[gameId] ?? null;
}
