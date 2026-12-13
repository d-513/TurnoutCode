// Dropdown for forms: the portal `Picker` with field looks, a placeholder and Field wiring.
import type { ReactNode } from "react";
import { Picker, type PickerOption } from "../Popover";
import { useControl } from "./field";

export type SelectOption<T extends string> = PickerOption<T>;

export function Select<T extends string>({
  label,
  value,
  onChange,
  options,
  placeholder = "Choose…",
  searchable,
  ...rest
}: {
  /** Accessible name; tests find the control by it (`pick(label, option)`). */
  label: string;
  /** `null` or a value that is no option shows the placeholder. */
  value: T | null;
  onChange: (value: T) => void;
  options: SelectOption<T>[];
  placeholder?: string;
  /** Adds a search box; on by default for long lists. */
  searchable?: boolean;
  icon?: ReactNode;
  disabled?: boolean;
  busy?: boolean;
  invalid?: boolean;
  mono?: boolean;
  id?: string;
  className?: string;
}) {
  const { invalid: _, ...props } = rest;
  const control = useControl(rest);
  const known = options.some((o) => o.value === value);
  return (
    <Picker
      {...props}
      id={control.id}
      describedBy={control["aria-describedby"]}
      invalid={control["aria-invalid"]}
      variant="field"
      label={label}
      value={(value ?? "") as T}
      options={options}
      onChange={onChange}
      searchable={searchable ?? options.length > 10}
      display={known ? undefined : <span className="text-placeholder">{placeholder}</span>}
    />
  );
}
