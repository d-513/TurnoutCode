// Text that speech models write for audio that has no speech in it (Whisper's habit: "Thank you.", "Thanks for
// watching!", "[BLANK_AUDIO]", the end of the prompt again). Live dictation cuts silence out before it sends anything,
// so these are rare; this catches what still gets through. Pure, tested.

/** What the model made of a piece, and what we know about the piece itself. */
export type Heard = {
  /** Seconds-worth of speech found in the piece (ms). */
  speechMs: number;
  /** Mean loudness of that speech, 0..1 RMS. */
  level: number;
};

/** Lower case, letters and digits only, single spaces. */
export function normalise(text: string): string {
  return text
    .toLowerCase()
    .replace(/[^\p{L}\p{N}\s']/gu, " ")
    .replace(/\s+/g, " ")
    .trim();
}

/** Never anything a person says into a message bar. */
const ALWAYS = [
  /^(thank you|thanks) (so much )?for (watching|listening|your attention|viewing)( this video)?$/,
  /^(please )?(like and )?subscribe( to (my|the|our) channel)?$/,
  /^(please )?(like|share)( and subscribe)?$/,
  /^see you (in the )?next (time|video)$/,
  /^(subtitles?|captions?|translated|transcribed|subtitled) by\b/,
  /^(subtitles?|captions?) (by|from) /,
  /\bamara org\b/,
  /^www \w+ \w+$/,
  /^sous titres?\b/,
  /^untertitel\b/,
  /^(blank audio|no speech|inaudible)$/,
];

/** Plausible words, but what Whisper says to near-silence; only dropped when the speech in the piece was weak or short. */
const WHEN_WEAK = new Set(["thank you", "thanks", "thank you very much", "you", "bye", "bye bye", "goodbye", "so", "uh", "um", "hmm", "mm", "the", "i m sorry", "i'm sorry"]);

/** Under this much speech, or this quiet, a piece is "weak". A real "thank you" is louder and longer than a rustle. */
const WEAK_MS = 350;
const WEAK_LEVEL = 0.02;

/** Brackets and notes only: `[BLANK_AUDIO]`, `(music)`, `*sigh*`, `♪ ♪`. */
function onlyTags(text: string): boolean {
  return !/[\p{L}\p{N}]/u.test(text.replace(/\[[^\]]*\]|\([^)]*\)|\*[^*]*\*|[♪♫]/gu, ""));
}

/** One word over and over, the way a model loops on noise. */
export function looping(text: string): boolean {
  const words = normalise(text).split(" ").filter(Boolean);
  if (words.length < 6) return false;
  const counts = new Map<string, number>();
  for (const w of words) counts.set(w, (counts.get(w) ?? 0) + 1);
  return Math.max(...counts.values()) / words.length >= 0.8;
}

/**
 * Whether `text` should be thrown away: nothing in it, a non-speech tag, a known hallucination, a loop, or just the
 * prompt that was sent with the audio (models echo it when they hear nothing).
 */
export function isHallucination(text: string, heard: Heard, prompt = ""): boolean {
  const t = text.trim();
  if (!t) return true;
  if (!/[\p{L}\p{N}]/u.test(t)) return true;
  if (onlyTags(t)) return true;
  const n = normalise(t);
  if (!n) return true;
  if (ALWAYS.some((re) => re.test(n))) return true;
  if (looping(t)) return true;
  const p = normalise(prompt);
  if (p && n.length >= 4 && (p === n || (p.endsWith(n) && heard.speechMs < 2_000))) return true;
  if (WHEN_WEAK.has(n) && (heard.speechMs < WEAK_MS || heard.level < WEAK_LEVEL)) return true;
  return false;
}
