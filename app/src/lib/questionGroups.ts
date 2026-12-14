import type { Question } from "./commands";

export type QuestionGroup = {
  key: string;
  label: string;
  questions: Question[];
};

/** Group by entity id; null/missing → Other. Preserve derive order within groups. */
export function groupQuestions(questions: Question[]): QuestionGroup[] {
  const order: string[] = [];
  const map = new Map<string, QuestionGroup>();
  for (const q of questions) {
    const key = q.entity ?? "__other__";
    let group = map.get(key);
    if (!group) {
      group = {
        key,
        label: q.entity ?? "Other",
        questions: [],
      };
      map.set(key, group);
      order.push(key);
    }
    group.questions.push(q);
  }
  return order.map((key) => map.get(key)!);
}
