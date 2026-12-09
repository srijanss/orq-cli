// Whether the server answered the last request any page made, and when. Every page header shows it,
// so moving between pages keeps the last known state instead of each page knowing its own.
export let connection = null;
const connectionListeners = new Set();

export function reportConnection(next) {
  connection = next;
  connectionListeners.forEach((listener) => listener());
}

export const RECONNECT_MS = 3000;

export function subscribeToConnection(listener) {
  connectionListeners.add(listener);
  return () => connectionListeners.delete(listener);
}
