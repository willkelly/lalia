// One limit for each address, before anything is read or stored.

// IPv4, or the /64 of IPv6. Only the header that Cloudflare itself sets.
export function network(ip) {
  const host = URL.parse(`https://${ip?.includes(":") ? `[${ip}]` : ip}`)?.hostname ?? "unknown";
  if (!host.startsWith("[")) return host;
  const address = host.slice(1, -1);
  // An IPv4 address inside IPv6 counts by itself.
  if (address.startsWith("::ffff:")) return address;
  const [head, tail] = address.split("::").map(part => part ? part.split(":") : []);
  return [...head, ...tail ? [...Array(8 - head.length - tail.length).fill("0"), ...tail] : []].slice(0, 4).join(":");
}

export async function limited(request, env) {
  const key = `lalia-registration:join:${network(request.headers.get("CF-Connecting-IP"))}`;
  return !(await env.AUTH_BURST.limit({ key })).success;
}
