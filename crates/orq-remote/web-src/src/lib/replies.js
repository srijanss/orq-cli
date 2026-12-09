export function isTextList(value) {
  return Array.isArray(value) && value.every((item) => typeof item === "string");
}

// A refused reply's reason in the server's words, or `fallback` when it gives none.
export async function reasonOf(response, fallback) {
  try {
    const reply = await response.json();
    return reply !== null && typeof reply.error === "string" ? reply.error : fallback;
  } catch (unreadable) {
    return fallback;
  }
}

// The server's reason for a refusal when it gave one, otherwise `fallback`.
export function pushRefusal(reply, fallback) {
  const data = reply && reply.data;
  return data !== null && typeof data === "object" && typeof data.error === "string" && data.error !== "" ? data.error : fallback;
}
