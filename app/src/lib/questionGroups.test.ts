import { describe, expect, it } from "vitest";
import { groupQuestions } from "./questionGroups";
import type { Question } from "./commands";

function q(partial: Partial<Question> & Pick<Question, "id">): Question {
  return {
    kind: "ambiguous_entity",
    prompt: "?",
    entity: null,
    name: null,
    facts: [],
    options: [],
    ...partial,
  };
}

describe("groupQuestions", () => {
  it("groups by entity and keeps derive order", () => {
    const groups = groupQuestions([
      q({ id: "a", entity: "person/lan", name: "Lan" }),
      q({ id: "b", entity: null }),
      q({ id: "c", entity: "person/lan", name: "Lan" }),
      q({ id: "d", entity: "person/alex", name: "Alex" }),
    ]);
    expect(groups.map((g) => g.key)).toEqual(["person/lan", "__other__", "person/alex"]);
    expect(groups[0].questions.map((x) => x.id)).toEqual(["a", "c"]);
    expect(groups[1].label).toBe("Other");
    expect(groups[2].label).toBe("person/alex");
  });
});
