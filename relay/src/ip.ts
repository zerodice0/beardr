export function ipPrefix(address: string): string {
  // Restrict input to address literals before using the URL parser for IPv6.
  if (!/^[a-fA-F0-9:.]{1,45}$/.test(address)) return "unknown";
  if (!address.includes(":")) {
    const parts = address.split(".");
    return parts.length === 4 && parts.every((part) => /^(?:0|[1-9]\d{0,2})$/.test(part) && Number(part) <= 255)
      ? `v4:${address}` : "unknown";
  }

  let canonical: string;
  try {
    canonical = new URL(`http://[${address}]/`).hostname.slice(1, -1);
  } catch {
    return "unknown";
  }
  const [left, right] = canonical.split("::");
  const head = left ? left.split(":") : [];
  const tail = right ? right.split(":") : [];
  const words = [...head, ...Array<string>(8 - head.length - tail.length).fill("0"), ...tail];
  if (words.slice(0, 5).every((word) => word === "0") && words[5] === "ffff") {
    const high = Number.parseInt(words[6], 16);
    const low = Number.parseInt(words[7], 16);
    return `v4:${high >> 8}.${high & 255}.${low >> 8}.${low & 255}`;
  }
  return `v6:${words.slice(0, 4).join(":")}`;
}
