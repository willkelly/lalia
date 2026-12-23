import { passkey } from "@better-auth/passkey";
import { betterAuth } from "better-auth";
import { APIError, createAuthMiddleware, getAuthoritativeSessionFromCtx } from "better-auth/api";
import { makeSignature } from "better-auth/crypto";
import { username } from "better-auth/plugins/username";
import { sendReset } from "./mail.mjs";
import { cancelAccountCodes } from "./registry-client.mjs";
import { maxPasswordLength, minPasswordLength, passwordProblem } from "./password.mjs";

function invalidLogin() {
  return new APIError("UNAUTHORIZED", {
    code: "INVALID_USERNAME_OR_PASSWORD", message: "Invalid username or password",
  });
}

function snowflake(value) {
  return typeof value === "string" && /^[1-9][0-9]{0,19}$/.test(value);
}

function execute(db, sql, ...args) {
  const statement = db.prepare(sql);
  return db.batch ? statement.bind(...args).run() : statement.run(...args);
}

// Refresh only an existing Discord binding, never an account found by
// mailbox. A collision disables reset until Discord reports a usable address.
async function refreshDiscord(auth, id, email, verified) {
  const { internalAdapter } = await auth.$context;
  const owner = await internalAdapter.findAccountOwnerByKey({ providerId: "discord", accountId: id });
  const db = auth.options.database;
  if (verified) {
    // Discord now attests that this mailbox belongs to a different ID.
    // It can no longer serve as recovery for the previous owner.
    await execute(db, `UPDATE user SET recoveryBlocked = 1
      WHERE email = ? AND discordId != ? AND recoveryBlocked = 0`, email, id);
  }
  if (!owner) {
    // D1 cannot wrap Better Auth's separate user and provider inserts in
    // one transaction. Reclaim only a stranded, unused admission blocking
    // this identity or verified mailbox, well after a concurrent callback.
    await execute(db, `DELETE FROM user WHERE (discordId = ? OR email = ?) AND suspended = 0
      AND julianday(createdAt) < julianday('now', '-10 minutes')
      AND NOT EXISTS (SELECT 1 FROM account WHERE userId = user.id)
      AND NOT EXISTS (SELECT 1 FROM session WHERE userId = user.id)
      AND NOT EXISTS (SELECT 1 FROM passkey WHERE userId = user.id)`, id, verified ? email : null);
    return null;
  }
  if (owner.kind !== "owned" || owner.user.discordId !== id || owner.user.suspended) {
    throw new APIError("FORBIDDEN");
  }
  const user = owner.user;
  if (!verified) {
    if (!user.recoveryBlocked) {
      await execute(db, "UPDATE user SET recoveryBlocked = 1 WHERE id = ?", user.id);
    }
  } else if (user.email !== email || user.recoveryBlocked) {
    await execute(db, `UPDATE user SET
      recoveryBlocked = EXISTS (SELECT 1 FROM user WHERE email = ? AND id != ?),
      email = CASE WHEN EXISTS (SELECT 1 FROM user WHERE email = ? AND id != ?) THEN email ELSE ? END
      WHERE id = ?`, email, user.id, email, user.id, email, user.id);
  }
  return user;
}

async function discordProfile(env, send, auth, { accessToken, scopes }) {
  if (typeof accessToken !== "string" || !accessToken) return null;
  async function get(path) {
    try {
      const response = await send(`https://discord.com/api/v10/users/@me${path}`, {
        redirect: "manual", headers: { Authorization: `Bearer ${accessToken}` },
      });
      return response.ok ? await response.json() : null;
    } catch {
      return null;
    }
  }
  const profile = await get("");
  if (!snowflake(profile?.id) || typeof profile.username !== "string" || !profile.username) return null;
  const { id, username } = profile;
  let email = typeof profile.email === "string" ? profile.email.trim().toLowerCase() : "";
  const emailVerified = !!email && profile.verified === true;
  const existing = await refreshDiscord(auth, id, email, emailVerified);
  if (!email) {
    // Better Auth requires an email even before looking up a returning user.
    // Only an existing Discord binding can supply it; never invent one.
    if (!existing) return null;
    email = existing.email;
  }
  return {
    user: { name: username, email, emailVerified },
    data: {
      id,
      // Look up the binding first. The callback checks membership using
      // the same token as the profile, never a stored account token.
      async hasRole() {
        if (!Array.isArray(scopes) || !scopes.includes("guilds.members.read")) return false;
        const member = await get(`/guilds/${env.DISCORD_GUILD_ID}/member`);
        return member?.user?.id === id
          && (member.guild_id === undefined || member.guild_id === env.DISCORD_GUILD_ID)
          && (member.pending === undefined || member.pending === false)
          && Array.isArray(member.roles) && member.roles.includes(env.DISCORD_ROLE_ID);
      },
    },
  };
}

export function freshMember(session) {
  const age = Date.now() - new Date(session?.session?.createdAt).getTime();
  return snowflake(session?.user?.discordId) && !session.user.suspended && age >= 0 && age < 600_000;
}

async function validateUserInfo({ user, source }, ctx, roles, env) {
  if (source.action === "link-account") {
    if (source.oauth?.providerId === "discord") return { error: "discord_already_bound" };
    // Better Auth also checks that the originating session is still live.
    // Recheck freshness at the callback, before it writes the new binding.
    const session = await getAuthoritativeSessionFromCtx(ctx);
    if (!freshMember(session) || session.user.id !== user.id) return { error: "sign_in_again" };
    return;
  }
  const creating = source.action === "create-user";
  if (!creating && source.action !== "sign-in") return;
  const { providerId, profile } = source.oauth ?? {};
  const discord = source.method === "oauth" && providerId === "discord";
  if (!discord || (creating && !user.emailVerified) || !await profile.hasRole()) {
    // Losing a role prevents a new automatic admission, not ordinary
    // sign-in or recovery of an existing linked account.
    if (creating) return { error: "discord_membership_required" };
    return;
  }
  roles.set(ctx.request, `${profile.id}:${env.DISCORD_GUILD_ID}:${env.DISCORD_ROLE_ID}`);
  // This is the pending insert, after Better Auth has stripped input:false
  // fields from the provider mapping. The database also requires this ID.
  if (creating) user.discordId = profile.id;
}

// Better Auth merges a hook's data into the write, so omitting keys would
// keep the original tokens (also on an explicit re-link).
function discardTokens() {
  return { data: {
    accessToken: null, refreshToken: null, idToken: null,
    accessTokenExpiresAt: null, refreshTokenExpiresAt: null,
  } };
}

// Verification identifiers are already hashed when these hooks run. Check
// the target user on issuance and again at atomic token consumption.
async function canReset(adapter, userId) {
  const user = await adapter.findUserById(userId);
  if (!snowflake(user?.discordId) || !user.emailVerified || !user.username
      || user.recoveryBlocked || user.suspended) return false;
  return !!(await adapter.findCredentialAccount(userId))?.password;
}

export function createAuth(env, database = env.AUTH_DB, send = fetch, ctx) {
  if (!database || typeof env.BETTER_AUTH_SECRET !== "string" || env.BETTER_AUTH_SECRET.length < 32
      || !env.DISCORD_CLIENT_ID || !env.DISCORD_CLIENT_SECRET
      || !snowflake(env.DISCORD_GUILD_ID) || !snowflake(env.DISCORD_ROLE_ID)) {
    throw new Error("Missing or invalid authentication configuration");
  }
  const socialProviders = {
    discord: {
      clientId: env.DISCORD_CLIENT_ID, clientSecret: env.DISCORD_CLIENT_SECRET,
      prompt: "consent", scope: ["guilds.members.read"],
      getUserInfo: tokens => discordProfile(env, send, auth, tokens),
    },
  };
  if (env.GOOGLE_CLIENT_ID && env.GOOGLE_CLIENT_SECRET) {
    socialProviders.google = {
      clientId: env.GOOGLE_CLIENT_ID, clientSecret: env.GOOGLE_CLIENT_SECRET,
      disableSignUp: true,
    };
  }
  const resetFields = env.EMAIL && env.RESET_FROM ? {
    resetEmail: { type: "string", required: false, input: false },
    resetMailboxKey: { type: "string", required: false, input: false },
  } : undefined;
  // The reset hook runs after the credential and session changes. Report a
  // partial result on this request only, without throwing from the hook.
  const resetWarnings = new WeakMap();
  // Never share a positive result between concurrent callbacks, even for
  // the same Discord identity. Keep only the exact scope, not the profile.
  const roles = new WeakMap();
  const auth = betterAuth({
    appName: "Lalia", baseURL: env.PUBLIC_ORIGIN, secret: env.BETTER_AUTH_SECRET,
    database, socialProviders, telemetry: { enabled: false },
    // Only report fixed categories at the Worker boundary, never provider
    // diagnostics, library exceptions, request URLs or form contents.
    logger: { disabled: true },
    advanced: {
      defaultCookieAttributes: { sameSite: "lax", secure: true, httpOnly: true },
      ipAddress: { ipAddressHeaders: ["cf-connecting-ip"] },
      backgroundTasks: ctx?.waitUntil && { handler: task => ctx.waitUntil(task) },
    },
    // entry.mjs enforces shared SQLite budgets before dispatch, including
    // per-identity limits that survive a change of address or Worker isolate.
    rateLimit: { enabled: false },
    disabledPaths: ["/sign-in/email"],
    hooks: {
      before: createAuthMiddleware(async ctx => {
        if (ctx.path !== "/reset-password") return;
        const message = passwordProblem(ctx.body?.newPassword);
        if (message) throw new APIError("BAD_REQUEST", { code: "WEAK_PASSWORD", message });
      }),
      after: createAuthMiddleware(async ctx => {
        if (ctx.path === "/reset-password" && resetWarnings.has(ctx.request)) {
          return Response.json(resetWarnings.get(ctx.request), { status: 409 });
        }
        if (ctx.path === "/sign-in/username" && ctx.context.returned?.body?.code === "EMAIL_NOT_VERIFIED") {
          // Throwing from an after hook retains the endpoint's original 403.
          return Response.json(invalidLogin().body, { status: 401 });
        }
      }),
    },
    session: {
      additionalFields: {
        discordSignIn: { type: "boolean", input: false, required: false, defaultValue: false },
        discordRole: { type: "string", input: false, returned: false, required: false },
      },
    },
    user: {
      additionalFields: {
        discordId: { type: "string", input: false, required: false, unique: true },
        recoveryBlocked: { type: "boolean", input: false, required: false },
        suspended: { type: "boolean", input: false, required: false },
      },
      validateUserInfo: (data, ctx) => validateUserInfo(data, ctx, roles, env),
    },
    account: {
      updateAccountOnSignIn: false,
      accountLinking: { disableImplicitLinking: true, allowDifferentEmails: true },
    },
    databaseHooks: {
      session: {
        create: { async before(session, ctx) {
          if (ctx?.path === "/sign-in/username") {
            const user = await ctx.context.internalAdapter.findUserById(session.userId);
            if (!user?.emailVerified || user.suspended) throw invalidLogin();
          }
          // The callback creates a session only after exchanging the code
          // with this provider. Linking a provider creates no session.
          const discordSignIn = ctx?.path === "/callback/:id" && ctx.params.id === "discord";
          const discordRole = discordSignIn ? roles.get(ctx.request) ?? null : null;
          return { data: { discordSignIn, discordRole } };
        } },
      },
      account: {
        create: { before(account, ctx) {
          // A credential removed during reset must not be recreated.
          if (account.providerId === "credential" && ctx?.path === "/reset-password") {
            throw new APIError("FORBIDDEN");
          }
          return discardTokens();
        } },
        update: { before: discardTokens },
        delete: { before(account) {
          if (account.providerId === "discord") throw new APIError("FORBIDDEN");
        } },
      },
      verification: {
        create: { async before({ value }, ctx) {
          if (ctx?.path !== "/request-password-reset") return;
          if (!resetFields || !await canReset(ctx.context.internalAdapter, value)) return false;
          // Bind the insert to the requested address, even if Discord changes
          // it during issuance. Only the keyed digest outlives the link.
          const resetEmail = ctx.body.email.toLowerCase();
          const resetMailboxKey = await makeSignature(`lalia/reset-mail:${resetEmail}`, env.BETTER_AUTH_SECRET);
          return { data: { resetEmail, resetMailboxKey } };
        } },
        delete: { before({ value, expiresAt }, ctx) {
          // Leave cleanup of unrelated expired rows alone.
          if (ctx?.path === "/reset-password" && expiresAt > new Date()) {
            return canReset(ctx.context.internalAdapter, value);
          }
        } },
      },
    },
    verification: { storeIdentifier: "hashed", additionalFields: resetFields },
    emailAndPassword: {
      enabled: true, disableSignUp: true, requireEmailVerification: true, minPasswordLength, maxPasswordLength,
      revokeSessionsOnPasswordReset: true,
      async onPasswordReset({ user }, request) {
        // Only the consumed reset link identifies the owner, not the cookie
        // of the browser that opened it.
        const failure = await cancelAccountCodes(ctx, env.PUBLIC_ORIGIN, user, "Password changed.");
        if (failure && request) resetWarnings.set(request, failure);
      },
      async sendResetPassword(data, request) {
        const { internalAdapter } = await auth.$context;
        const current = await internalAdapter.findUserById(data.user.id);
        if (current?.email === data.user.email && current.emailVerified && !current.recoveryBlocked && !current.suspended) {
          try {
            await sendReset(env, data, request);
          } catch {
            console.error("Lalia password reset email delivery failed");
            // Allow another request, but count the attempt: the provider
            // might have accepted delivery before reporting an error.
            await internalAdapter.deleteVerificationByIdentifier(`reset-password:${data.token}`);
          }
        }
      },
    },
    plugins: [
      username(),
      passkey({
        rpName: "Lalia", rpID: new URL(env.PUBLIC_ORIGIN).hostname, origin: env.PUBLIC_ORIGIN,
        // Better Auth also enforces the UV flag in both verification endpoints.
        authenticatorSelection: { residentKey: "required", userVerification: "required" },
        registration: {
          afterVerification({ clientData }) {
            // Discoverability is reported by the client, unlike the UV flag.
            if (clientData.clientExtensionResults?.credProps?.rk !== true) {
              throw new APIError("BAD_REQUEST", {
                code: "DISCOVERABLE_PASSKEY_REQUIRED",
                message: "Use a browser and passkey that support signing in without a username.",
              });
            }
          },
        },
      }),
    ],
  });
  return auth;
}
