// Count observations, including Wait and unsuccessful actions. Proposing
// another click in the same step (e.g. opening a picker) isn't progress.
export function unchanged<T>() {
  let previous: T;
  let count = 0;
  return (value: T) => {
    count = value === previous ? count + 1 : 0;
    previous = value;
    return count;
  };
}

export const exploreSteps = 24;
export const stepLimit = 24;
// While Bombadil instruments the Flutter bundle it can extract many
// observations of an empty page before the first UI is available.
export const startupLimit = 512;
