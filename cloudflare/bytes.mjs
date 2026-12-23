const encoder = new TextEncoder();
export const digest = async text => new Uint8Array(await crypto.subtle.digest("SHA-256", encoder.encode(text)));
export const hex = bytes => bytes.toHex();
export const base64url = bytes => bytes.toBase64({ alphabet: "base64url", omitPadding: true });
export function same(a, b) {
  const [x, y] = [a, b].map(text => encoder.encode(text));
  return x.length === y.length && crypto.subtle.timingSafeEqual(x, y);
}
