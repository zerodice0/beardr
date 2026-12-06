const defaults = { prefix: 10, asn: 50, global: 1000 };
// At most 4,001 new budget rows per day, below Cron's 6,000 daily cleanup capacity.
const maxDailyLimit = 2000;
export type RegistrationLimits = typeof defaults;
// Cache validated deployment configuration, not request state.
const byEnvironment = new WeakMap<Env, RegistrationLimits>();

function limit(value: unknown, scope: keyof RegistrationLimits): number {
  if (typeof value === "number" && Number.isInteger(value) && value >= 1 && value <= maxDailyLimit) return value;
  console.warn(JSON.stringify({ event: "invalid_registration_limit", scope, fallback: defaults[scope] }));
  return defaults[scope];
}

export function registrationLimits(env: Env): RegistrationLimits {
  const cached = byEnvironment.get(env);
  if (cached) return cached;
  const limits = {
    prefix: limit(env.REGISTRATION_LIMIT_PREFIX, "prefix"),
    asn: limit(env.REGISTRATION_LIMIT_ASN, "asn"),
    global: limit(env.REGISTRATION_LIMIT_GLOBAL, "global"),
  };
  byEnvironment.set(env, limits);
  return limits;
}
