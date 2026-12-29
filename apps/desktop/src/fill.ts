// SPDX-License-Identifier: MIT

/**
 * A catalogue template (`meeting_words.rs`) with its named placeholders,
 * `{name}`, filled with data. A placeholder with no value is left as it is.
 */
export function fill(template: string, values: Record<string, string | number>): string {
  return template.replace(/\{(\w+)\}/g, (whole, name: string) =>
    name in values ? String(values[name]) : whole,
  );
}
