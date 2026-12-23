const api = "https://discord.com/api/v10";

export function authorizeURL(env, back, state) {
  return `https://discord.com/oauth2/authorize?${new URLSearchParams({
    client_id: env.DISCORD_CLIENT_ID, response_type: "code", redirect_uri: back,
    scope: "identify guilds.members.read", state, prompt: "consent",
  })}`;
}

// Who signed in, and whether they have the role now. Null if Discord gave no
// clear answer. Its token is used here and forgotten.
export async function visitor(env, back, code) {
  const read = async (path, init) => {
    const reply = await fetch(api + path, init).catch(() => null);
    return { status: reply?.status, body: reply?.ok ? await reply.json().catch(() => null) : null };
  };
  const { body: login } = await read("/oauth2/token", { method: "POST", body: new URLSearchParams({
    client_id: env.DISCORD_CLIENT_ID, client_secret: env.DISCORD_CLIENT_SECRET,
    grant_type: "authorization_code", redirect_uri: back, code,
  }) });
  if (typeof login?.access_token !== "string") return null;
  const init = { headers: { Authorization: `Bearer ${login.access_token}` } };
  const { body: user } = await read("/users/@me", init);
  if (!/^[1-9]\d{0,19}$/.test(user?.id)) return null;
  const person = access => ({ id: user.id, name: String(user.global_name || user.username || "").slice(0, 100), access });
  if (user.id === env.FOUNDER_DISCORD_ID) return person("founder");
  const { status, body: member } = await read(`/users/@me/guilds/${env.DISCORD_GUILD_ID}/member`, init);
  // Not on the server.
  if (status === 404) return person("none");
  if (!Array.isArray(member?.roles)) return null;
  return person(member.roles.includes(env.DISCORD_ROLE_ID) && !member.pending ? "role" : "none");
}
