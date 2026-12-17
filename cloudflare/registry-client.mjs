export async function registry(ctx, origin, action, data) {
  const target = ctx.exports.Registration.getByName(origin);
  return target.fetch(new Request(`${origin}/internal/${action}`, {
    method: "POST", headers: { "Content-Type": "application/json" },
    body: JSON.stringify(data),
  }));
}

// D1 has already committed. Don't report a failed change or encourage
// replaying a spent reset link when only the registry call failed.
export async function cancelAccountCodes(ctx, origin, user, change) {
  const response = await registry(ctx, origin, "cancel-account", { account_id: user.id }).catch(() => null);
  if (response?.ok && (await response.json().catch(() => null))?.cancelled === true) return null;
  return {
    committed: true,
    error: "codes_not_cancelled",
    message: `${change} Pending device codes may still work. Sign in again and cancel any pending codes on your account page.`,
  };
}
