export const minPasswordLength = 15;
export const maxPasswordLength = 128;

// Check whole passwords locally, including common padding and substitutions.
// Never send a password or even a hash prefix to a third party.
const common = new Set(`
  password passwordplease passwordforlife passcode passphrase passwordabcd
  changeme letmein welcome welcomeback administrator admin default secret
  iloveyou iloveyousomuch iloveyouforever loveyou forever princess sunshine
  monkey dragon football baseball superman trustnoone whatever opensesame
  qwerty qwertyuiop asdfghjkl zxcvbnm qazwsxedcrfvtgbyhnujmikolp
  correcthorsebatterystaple thisismypassword thisisapassword mypassword
  lalia laliapassword discord discordpassword passwordispassword
`.trim().split(/\s+/));

function predictable(value) {
  if (value.length < 5) return false;
  if (/^(.+)\1+$/su.test(value)) return true;
  return ["0123456789", "abcdefghijklmnopqrstuvwxyz", "qwertyuiopasdfghjklzxcvbnm"]
    .some(row => row.repeat(Math.ceil(value.length / row.length) + 1).includes(value)
      || [...row].reverse().join("").repeat(Math.ceil(value.length / row.length) + 1).includes(value));
}

export function passwordProblem(password) {
  if (typeof password !== "string" || password.length > maxPasswordLength
      || !password.isWellFormed() || [...password].length < minPasswordLength) {
    return `Use a password of ${minPasswordLength}–${maxPasswordLength} characters.`;
  }
  // Normalize for comparison only. Better Auth hashes the original input.
  const folded = password.normalize("NFKC").toLowerCase().replace(/[\s\p{Cf}]/gu, "");
  const compact = folded.replace(/[\p{P}\p{S}]/gu, "");
  const letters = compact.replace(/\p{N}/gu, "");
  const core = folded.replace(/^[\d\p{P}\p{S}]+|[\d\p{P}\p{S}]+$/gu, "")
    .replaceAll("@", "a").replaceAll("0", "o").replaceAll("$", "s");
  if (new Set(folded).size < 5 || [folded, compact, letters, core].some(predictable)
      || common.has(core) || common.has(letters)) {
    return "Choose a less predictable password. Try several unrelated words instead of common phrases or repeated patterns.";
  }
}
