// Use a fixed destination page. The fragment stays in the browser and
// cannot be included in HTTP access logs or referrers.
export async function sendReset(env, { user, token }) {
  if (!user.emailVerified || !user.username || !env.EMAIL || !env.RESET_FROM) return;
  const url = `${env.PUBLIC_ORIGIN}/account/reset#${encodeURIComponent(token)}`;
  await env.EMAIL.send({
    from: env.RESET_FROM,
    to: user.email,
    subject: "Reset your Lalia password",
    text: `Follow this link to choose a new Lalia password:\n\n${url}\n\n` +
      "If you didn't request this, you can ignore this email. Never send this link to anyone.",
  });
}
