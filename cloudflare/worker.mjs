import { handle, json, rejectDeviceRequest } from "./http.mjs";
import { Registry } from "./registration.mjs";

export class Registration {
  constructor(ctx, env) {
    this.env = env;
    this.registry = new Registry(ctx.storage);
  }

  fetch(request) {
    return handle(request, this.env, this.registry);
  }

  alarm() {
    return this.registry.alarm(Date.now());
  }
}

export default {
  async fetch(request, env, ctx) {
    const response = rejectDeviceRequest(request, env);
    if (response) return response;
    try {
      return await ctx.exports.Registration.getByName(env.PUBLIC_ORIGIN).fetch(request);
    } catch {
      return json(503, { error: "unavailable" });
    }
  },
};
