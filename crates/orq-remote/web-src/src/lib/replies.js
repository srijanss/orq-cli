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
