import type { Avatar, FaceEffects, FaceMode, FaceSettings, FaceShape, Gesture, HandSettings, HandsState, HandStyle, Mood, TrackState } from "./types";

export const defaultFaceEffects: FaceEffects = {
  animeEyes: 0,
  cartoonShading: 0,
  smoothSkin: 0,
  enhance: 0,
  lighting: 0,
  outlines: false,
  animatedExpressions: false,
};

export const defaultHands: HandSettings = {
  enabled: true,
  left: true,
  right: true,
  gestures: true,
  sensitivity: 0.5,
  smoothing: 0.5,
  intensity: 1,
  style: "natural",
};

export const defaultFace: FaceSettings = {
  mode: "original",
  avatars: { avatar3d: "preset:nova", anime: "preset:sakura", character: "preset:mochi", custom: null },
  placement: "character",
  effects: defaultFaceEffects,
  cartoonStrength: 0.8,
  smoothing: 0.5,
  expressiveness: 1,
  privacyShield: false,
  engine: "auto",
  backdrop: { image: null, blur: 0, dim: 0 },
  hands: defaultHands,
};

/** Merge saved settings over the defaults (older saves may lack newer fields). */
export function mergeFace(saved: Partial<FaceSettings> | undefined): FaceSettings {
  return {
    ...defaultFace,
    ...(saved ?? {}),
    effects: { ...defaultFaceEffects, ...(saved?.effects ?? {}) },
    avatars: { ...defaultFace.avatars, ...(saved?.avatars ?? {}) },
    backdrop: { ...defaultFace.backdrop, ...(saved?.backdrop ?? {}) },
    hands: { ...defaultHands, ...(saved?.hands ?? {}) },
  };
}

export const isAvatarMode = (m: FaceMode) => m === "avatar3d" || m === "anime" || m === "character" || m === "custom";

export function faceActive(f: FaceSettings): boolean {
  const e = f.effects;
  return f.mode !== "original" || e.animeEyes > 0.01 || e.cartoonShading > 0.01 || e.smoothSkin > 0.01 || e.enhance > 0.01 || e.lighting > 0.01 || e.outlines || e.animatedExpressions;
}

export function needsTracking(f: FaceSettings): boolean {
  const e = f.effects;
  return isAvatarMode(f.mode) || f.mode === "cartoon" || e.animeEyes > 0.01 || e.smoothSkin > 0.01 || e.enhance > 0.01 || e.lighting > 0.01 || e.animatedExpressions;
}

export type EffectKey = keyof FaceEffects;

/** Which effects change the picture in the current mode and placement. */
export function applicableEffects(f: FaceSettings): Set<EffectKey> {
  if (!isAvatarMode(f.mode)) return new Set<EffectKey>(["animeEyes", "smoothSkin", "cartoonShading", "enhance", "lighting", "outlines", "animatedExpressions"]);
  if (f.placement === "face") return new Set<EffectKey>(["cartoonShading", "enhance", "lighting", "outlines", "animatedExpressions"]);
  return new Set<EffectKey>(["outlines", "animatedExpressions"]);
}

export const faceModes: { value: FaceMode; label: string; description: string }[] = [
  { value: "original", label: "Original", description: "Your real camera" },
  { value: "avatar3d", label: "3D Avatar", description: "A shaded 3D character that moves with you" },
  { value: "anime", label: "Anime", description: "An anime character with big expressive eyes" },
  { value: "cartoon", label: "Cartoon", description: "You, drawn as an illustration" },
  { value: "character", label: "Character", description: "A cat, fox, bear, robot or alien" },
  { value: "custom", label: "Custom", description: "An avatar you made or imported" },
];

export const trackLabel: Record<TrackState, string> = {
  off: "Off",
  loading: "Loading models",
  unavailable: "Unavailable",
  searching: "Looking for a face",
  tracking: "Tracking",
  holding: "Holding",
  lost: "Face lost",
};

export const handsStateLabel: Record<HandsState, string> = {
  off: "Off",
  loading: "Loading models",
  unavailable: "Unavailable",
  searching: "Looking for hands",
  tracking: "Tracking",
};

export const gestureLabel: Record<Gesture, string> = {
  openPalm: "Open palm",
  fist: "Fist",
  thumbsUp: "Thumbs up",
  thumbsDown: "Thumbs down",
  pointing: "Pointing",
  peace: "Peace",
  ok: "OK",
  pinch: "Pinch",
  wave: "Waving",
  rockOn: "Rock on",
  callMe: "Call me",
};

export const handStyles: { value: HandStyle; label: string; description: string }[] = [
  { value: "natural", label: "Natural", description: "Follows your hands faithfully" },
  { value: "expressive", label: "Expressive", description: "Bigger, bouncier moves and crisp gestures" },
  { value: "calm", label: "Calm", description: "Gentle, slower moves" },
];

export const moodLabel: Record<Mood, string> = {
  neutral: "Neutral",
  happy: "Happy",
  surprised: "Surprised",
  angry: "Angry",
  sad: "Sad",
  sleepy: "Sleepy",
};

export const palettes = {
  skin: ["#ffe0d2", "#f3d2b9", "#f1c27d", "#e8b996", "#c68a62", "#8d5524", "#5c3a21", "#3b2219"],
  fur: ["#f6c28b", "#f08a3c", "#8b5a3c", "#d9d4cc", "#9aa5b1", "#8be38b", "#b39ddb", "#4a4a52"],
  hair: ["#141414", "#2b1a14", "#6b4a2b", "#a0522d", "#d6a756", "#e9edf5", "#f49ac2", "#2d5bd6", "#ff7f11", "#5fb35f"],
  eyes: ["#3b2414", "#5a3a22", "#4a6b8a", "#3f7f5f", "#2aa6c9", "#7b4fd6", "#d6334a", "#f5c518", "#35e0ff", "#151515"],
  lips: ["#c0605f", "#a8645a", "#b5615b", "#d9777f", "#8e3b46", "#e8a0a0"],
  cloth: ["#f7f7ff", "#ece6d8", "#20232a", "#1d3557", "#3c6e71", "#3f7d52", "#e07a5f", "#7b2cbf", "#ff8fab", "#06d6a0", "#3a86ff", "#f2c14e"],
  accessory: ["#20232a", "#17171b", "#f2f2f2", "#f1e8d6", "#e63973", "#5b3a29", "#d4af37", "#3a86ff"],
  scarf: ["#7a4632", "#9b1c24", "#1d3557", "#3f7d52", "#d4af37", "#20232a"],
  backdrop: ["#1d2b3a", "#2b2d42", "#264653", "#3d2c49", "#10002b", "#d8392d", "#ffd6e8", "#cfe7ff", "#fff1d6", "#d8f3dc", "#e8e1d4"],
};

/** Choices for the avatar editor. */
export const avatarOptions = {
  style: [
    { value: "realistic", label: "3D" },
    { value: "anime", label: "Anime" },
    { value: "cartoon", label: "Cartoon" },
    { value: "chibi", label: "Chibi" },
  ],
  species: [
    { value: "human", label: "Human" },
    { value: "cat", label: "Cat" },
    { value: "fox", label: "Fox" },
    { value: "bear", label: "Bear" },
    { value: "robot", label: "Robot" },
    { value: "alien", label: "Alien" },
  ],
  build: [
    { value: "feminine", label: "Feminine" },
    { value: "neutral", label: "Neutral" },
    { value: "masculine", label: "Masculine" },
  ],
  hair: [
    { value: "short", label: "Short" },
    { value: "buzz", label: "Buzz cut" },
    { value: "bob", label: "Bob" },
    { value: "long", label: "Long" },
    { value: "ponytail", label: "Ponytail" },
    { value: "bun", label: "Bun" },
    { value: "spiky", label: "Spiky" },
    { value: "curly", label: "Curly" },
    { value: "twintails", label: "Twin tails" },
    { value: "bald", label: "None" },
  ],
  eyes: [
    { value: "round", label: "Round" },
    { value: "almond", label: "Almond" },
    { value: "sleepy", label: "Sleepy" },
    { value: "sparkle", label: "Sparkle (anime)" },
    { value: "cat", label: "Cat" },
  ],
  resting: [
    { value: "neutral", label: "Neutral" },
    { value: "smile", label: "Smile" },
    { value: "smirk", label: "Smirk" },
    { value: "sleepy", label: "Sleepy" },
  ],
  glasses: [
    { value: "none", label: "None" },
    { value: "round", label: "Round" },
    { value: "square", label: "Square" },
    { value: "sunglasses", label: "Sunglasses" },
  ],
  headwear: [
    { value: "none", label: "None" },
    { value: "beanie", label: "Beanie" },
    { value: "cap", label: "Cap" },
    { value: "headphones", label: "Headphones" },
    { value: "bow", label: "Bow" },
    { value: "catEars", label: "Cat ears" },
    { value: "crown", label: "Crown" },
    { value: "topi", label: "Topi (Bhadgaule)" },
    { value: "dhakaTopi", label: "Dhaka topi" },
  ],
  facialHair: [
    { value: "none", label: "None" },
    { value: "stubble", label: "Stubble" },
    { value: "beard", label: "Beard" },
    { value: "mustache", label: "Mustache" },
  ],
  outfit: [
    { value: "tee", label: "T-shirt" },
    { value: "hoodie", label: "Hoodie" },
    { value: "sweater", label: "Sweater" },
    { value: "jacket", label: "Jacket" },
    { value: "suit", label: "Suit" },
    { value: "dress", label: "Dress" },
    { value: "daura", label: "Daura" },
  ],
  scarf: [
    { value: "none", label: "None" },
    { value: "plaid", label: "Checked" },
    { value: "dhaka", label: "Dhaka" },
    { value: "solid", label: "Plain" },
  ],
} as const;

export const defaultFaceShape: FaceShape = {
  width: 0,
  length: 0,
  jaw: 0,
  chin: 0,
  eyeSpacing: 0,
  eyeHeight: 0,
  browHeight: 0,
  noseLength: 0,
  mouthHeight: 0,
  mouthWidth: 0,
};

/** Face shape sliders: the label and what each end means. */
export const faceShapeSliders: { key: keyof FaceShape; label: string; low: string; high: string }[] = [
  { key: "width", label: "Face width", low: "Narrow", high: "Wide" },
  { key: "length", label: "Face length", low: "Short", high: "Long" },
  { key: "jaw", label: "Jaw", low: "Tapered", high: "Square" },
  { key: "chin", label: "Chin", low: "Pointed", high: "Broad" },
  { key: "eyeSpacing", label: "Eye spacing", low: "Close", high: "Wide" },
  { key: "eyeHeight", label: "Eye height", low: "Higher", high: "Lower" },
  { key: "browHeight", label: "Brows", low: "Low", high: "High" },
  { key: "noseLength", label: "Nose length", low: "Short", high: "Long" },
  { key: "mouthHeight", label: "Mouth height", low: "Higher", high: "Lower" },
  { key: "mouthWidth", label: "Mouth width", low: "Narrow", high: "Wide" },
];

/** A fresh custom avatar based on another one. */
export function cloneAvatar(a: Avatar, name?: string): Avatar {
  return { ...a, id: "", name: name ?? `${a.name} (copy)` };
}

/** Cache of rendered avatar portraits, keyed by the avatar's look. */
const portraitCache = new Map<string, Promise<string>>();

export function avatarKey(a: Avatar, size: number, yaw: number): string {
  const { id: _id, name: _name, ...look } = a;
  return `${size}|${yaw.toFixed(2)}|${JSON.stringify(look)}`;
}

export function cachedPortrait(a: Avatar, size: number, yaw: number, render: (a: Avatar, size: number, yaw: number) => Promise<string>): Promise<string> {
  const key = avatarKey(a, size, yaw);
  let p = portraitCache.get(key);
  if (!p) {
    p = render(a, size, yaw).catch((e) => {
      portraitCache.delete(key);
      throw e;
    });
    portraitCache.set(key, p);
    if (portraitCache.size > 200) {
      const first = portraitCache.keys().next().value;
      if (first !== undefined) portraitCache.delete(first);
    }
  }
  return p;
}
