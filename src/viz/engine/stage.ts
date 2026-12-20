// Stage scenes: lit 3D sets in the spirit of Trippin's Unity shows (written
// for JukeBox, no Trippin code). Neon light is faked in the materials: every
// surface knows how far it is from the nearest portal and takes that
// portal's colour, so dozens of "lights" cost nothing, and the wet floor is a
// real reflection.
import { neonHall } from "./stage/neonHall";
import { lasers } from "./stage/lasers";
import { movingHeads } from "./stage/movingHeads";
import { lightForest } from "./stage/lightForest";
import { gimbal } from "./stage/gimbal";
import { synthwave } from "./stage/synthwave";

export { neonHall, lasers, movingHeads, lightForest, gimbal, synthwave };
export const STAGE_ENGINES = [neonHall, lasers, movingHeads, lightForest, gimbal, synthwave];
