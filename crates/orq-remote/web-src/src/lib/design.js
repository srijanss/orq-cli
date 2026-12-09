export const textOr = (value, fallback = "") => (typeof value === "string" ? value : fallback);
export const listOf = (value) => (Array.isArray(value) ? value : []);
export const sizeOf = (width, height) => (Number.isInteger(width) && Number.isInteger(height) ? width + " × " + height : null);

// The run's design rounds as the server shapes them, or null when there are none or they are not that shape.
export function designOf(run) {
  const design = run.design;
  if (design === null || typeof design !== "object") return null;
  const rounds = listOf(design.rounds).filter((round) => round !== null && typeof round === "object" && Number.isInteger(round.round));
  return rounds.length === 0 ? null : { of: Number.isInteger(design.of) ? design.of : null, rounds };
}

// A design group run's members as the server shapes them, in the group's order, each with its own design rounds
// (null without one), or null for a run that is no design group.
export function designGroupOf(run) {
  const group = run.design_group;
  if (group === null || typeof group !== "object") return null;
  const members = listOf(group.members)
    .filter((member) => member !== null && typeof member === "object" && typeof member.feature === "string" && member.feature !== "")
    .map((member) => ({
      feature: member.feature,
      state: textOr(member.state),
      round: Number.isInteger(member.round) ? member.round : null,
      step: textOr(member.step),
      components: listOf(member.components).filter((id) => typeof id === "string" && id !== ""),
      design: designOf({ design: member.design }),
      awaitingDelivery: member.ledger_status === "awaiting_delivery",
    }));
  if (members.length === 0) return null;
  return { at: Number.isInteger(group.at) ? group.at : null, of: Number.isInteger(group.of) ? group.of : members.length, stopped: typeof group.stopped === "string" && group.stopped !== "" ? group.stopped : null, members };
}

