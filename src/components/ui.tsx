import { useId, type ReactNode } from "react";
import { Check } from "lucide-react";
import { cx } from "../lib/format";

export function Section({ title, action, children, className }: { title: string; action?: ReactNode; children: ReactNode; className?: string }) {
  return (
    <section className={cx("border-b border-line px-4 pb-4 pt-3.5", className)}>
      <div className="mb-3 flex h-6 items-center justify-between">
        <h3 className="text-[12.5px] font-semibold tracking-[-0.005em] text-fg">{title}</h3>
        {action}
      </div>
      <div className="space-y-3">{children}</div>
    </section>
  );
}

export function Field({ label, hint, children }: { label: string; hint?: ReactNode; children: ReactNode }) {
  return (
    <label className="block">
      <div className="mb-1.5 flex items-baseline justify-between text-dim">
        <span>{label}</span>
        {hint && <span className="tnum text-[11.5px] text-faint">{hint}</span>}
      </div>
      {children}
    </label>
  );
}

export function Select<T extends string>({
  value,
  onChange,
  options,
  disabled,
  placeholder,
}: {
  value: T | "";
  onChange: (v: T) => void;
  options: { value: T; label: string }[];
  disabled?: boolean;
  placeholder?: string;
}) {
  return (
    <div className="relative">
      <select
        value={value}
        disabled={disabled}
        onChange={(e) => onChange(e.target.value as T)}
        className="h-9 w-full appearance-none truncate rounded-lg border border-line bg-raised pl-3 pr-8 text-fg transition-colors hover:border-line-strong focus-visible:border-accent disabled:cursor-not-allowed disabled:opacity-50"
      >
        {placeholder !== undefined && <option value="">{placeholder}</option>}
        {options.map((o) => (
          <option key={o.value} value={o.value}>
            {o.label}
          </option>
        ))}
      </select>
      <svg className="pointer-events-none absolute right-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-dim" viewBox="0 0 16 16" fill="none">
        <path d="M4 6l4 4 4-4" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" />
      </svg>
    </div>
  );
}

export function Slider({
  value,
  min,
  max,
  step = 0.01,
  onChange,
  onCommit,
  disabled,
}: {
  value: number;
  min: number;
  max: number;
  step?: number;
  onChange: (v: number) => void;
  onCommit?: (v: number) => void;
  disabled?: boolean;
}) {
  const fill = ((value - min) / (max - min)) * 100;
  return (
    <input
      type="range"
      className="w-full"
      min={min}
      max={max}
      step={step}
      value={value}
      disabled={disabled}
      style={{ ["--fill" as string]: `${fill}%` }}
      onChange={(e) => onChange(Number(e.target.value))}
      onPointerUp={(e) => onCommit?.(Number((e.target as HTMLInputElement).value))}
    />
  );
}

/**
 * On/off setting. The whole row is the control: label, optional description and the switch
 * itself all toggle it, and the current state is spelled out next to the track.
 */
export function Switch({
  label,
  description,
  checked,
  onChange,
  disabled,
  disabledReason,
  icon,
}: {
  label: string;
  description?: ReactNode;
  checked: boolean;
  onChange: (v: boolean) => void;
  disabled?: boolean;
  /** Shown in place of the description while disabled, so the lock is explained. */
  disabledReason?: string;
  icon?: ReactNode;
}) {
  const id = useId();
  const note = disabled && disabledReason ? disabledReason : description;
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-labelledby={`${id}-l`}
      aria-describedby={note ? `${id}-d` : undefined}
      disabled={disabled}
      onClick={() => onChange(!checked)}
      className="group -mx-2 flex w-[calc(100%+1rem)] items-center gap-3 rounded-lg px-2 py-2 text-left transition-colors hover:bg-hover disabled:cursor-not-allowed disabled:hover:bg-transparent"
    >
      <span className="min-w-0 flex-1">
        <span id={`${id}-l`} className="flex items-center gap-2 font-medium text-fg group-disabled:text-dim">
          {icon && <span className="shrink-0 text-dim">{icon}</span>}
          {label}
        </span>
        {note && (
          <span id={`${id}-d`} className="mt-0.5 block text-[11.5px] font-normal leading-snug text-faint">
            {note}
          </span>
        )}
      </span>
      <span aria-hidden className={cx("w-6 shrink-0 text-right text-[11.5px] font-semibold", checked ? "text-accent" : "text-faint", disabled && "opacity-60")}>
        {checked ? "On" : "Off"}
      </span>
      <SwitchTrack checked={checked} disabled={disabled} />
    </button>
  );
}

function SwitchTrack({ checked, disabled }: { checked: boolean; disabled?: boolean }) {
  return (
    <span
      aria-hidden
      className={cx(
        "relative inline-flex h-[22px] w-10 shrink-0 items-center rounded-full border-[1.5px] transition-colors duration-150",
        checked ? "border-accent bg-accent" : "border-control bg-bg group-hover:border-dim",
        disabled && "opacity-45",
      )}
    >
      <span
        className={cx(
          "flex h-4 w-4 items-center justify-center rounded-full shadow-[0_1px_2px_rgb(0_0_0/0.4)] transition-[transform,background-color] duration-150 ease-out",
          checked ? "translate-x-[19px] bg-white text-accent" : "translate-x-[2px] bg-dim",
        )}
      >
        {checked && <Check size={10} strokeWidth={3.5} />}
      </span>
    </span>
  );
}

export function Segmented<T extends string>({
  value,
  onChange,
  options,
  disabled,
  size = "md",
}: {
  value: T;
  onChange: (v: T) => void;
  options: { value: T; label: ReactNode; title?: string }[];
  disabled?: boolean;
  size?: "sm" | "md";
}) {
  return (
    <div role="group" className={cx("flex rounded-lg border border-line bg-bg p-[3px]", disabled && "cursor-not-allowed opacity-50")}>
      {options.map((o) => (
        <button
          key={o.value}
          type="button"
          title={o.title}
          aria-pressed={value === o.value}
          disabled={disabled}
          onClick={() => onChange(o.value)}
          className={cx(
            "flex flex-1 items-center justify-center gap-1.5 rounded-md font-medium transition-colors disabled:cursor-not-allowed",
            size === "sm" ? "h-7 text-[12px]" : "h-8",
            value === o.value ? "bg-line-strong text-fg shadow-[0_1px_2px_rgb(0_0_0/0.35)]" : "text-dim enabled:hover:bg-raised enabled:hover:text-fg",
          )}
        >
          {o.label}
        </button>
      ))}
    </div>
  );
}

export function Button({
  children,
  onClick,
  variant = "secondary",
  disabled,
  className,
  title,
  type = "button",
}: {
  children: ReactNode;
  onClick?: () => void;
  variant?: "primary" | "secondary" | "ghost" | "danger";
  disabled?: boolean;
  className?: string;
  title?: string;
  type?: "button" | "submit";
}) {
  return (
    <button
      type={type}
      title={title}
      disabled={disabled}
      onClick={onClick}
      className={cx(
        "inline-flex h-8 items-center justify-center gap-1.5 rounded-lg px-3 font-medium transition-colors disabled:cursor-not-allowed disabled:opacity-40",
        variant === "primary" && "bg-accent text-[#06101f] enabled:hover:bg-[#6aacff]",
        variant === "secondary" && "border border-line-strong bg-raised text-fg enabled:hover:bg-hover",
        variant === "ghost" && "text-dim enabled:hover:bg-hover enabled:hover:text-fg",
        variant === "danger" && "border border-rec/30 bg-rec/10 text-[#ff8a80] enabled:hover:bg-rec/20",
        className,
      )}
    >
      {children}
    </button>
  );
}

export function IconButton({
  children,
  onClick,
  title,
  active,
  disabled,
  className,
}: {
  children: ReactNode;
  onClick?: () => void;
  title: string;
  active?: boolean;
  disabled?: boolean;
  className?: string;
}) {
  return (
    <button
      type="button"
      title={title}
      aria-label={title}
      disabled={disabled}
      onClick={onClick}
      className={cx(
        "inline-flex h-8 w-8 items-center justify-center rounded-lg transition-colors disabled:cursor-not-allowed disabled:opacity-35",
        active ? "bg-hover text-fg" : "text-dim enabled:hover:bg-hover enabled:hover:text-fg",
        className,
      )}
    >
      {children}
    </button>
  );
}

export function LevelMeter({ level, active }: { level: number; active: boolean }) {
  const db = level > 0 ? 20 * Math.log10(level) : -60;
  const pct = Math.max(0, Math.min(100, ((db + 60) / 60) * 100));
  return (
    <div className="h-1.5 w-full overflow-hidden rounded-full bg-line">
      <div
        className={cx("h-full rounded-full transition-[width] duration-75", !active ? "bg-faint" : pct > 92 ? "bg-rec" : pct > 75 ? "bg-pause" : "bg-ok")}
        style={{ width: `${active ? pct : 0}%` }}
      />
    </div>
  );
}

export function Banner({ kind, children, action }: { kind: "error" | "warn" | "info"; children: ReactNode; action?: ReactNode }) {
  return (
    <div
      className={cx(
        "flex items-start gap-3 rounded-lg border px-3 py-2.5 text-[12.5px] leading-snug",
        kind === "error" && "border-rec/30 bg-rec/10 text-[#ffb4ae]",
        kind === "warn" && "border-pause/30 bg-pause/10 text-[#ffd99a]",
        kind === "info" && "border-line bg-raised text-dim",
      )}
    >
      <div className="min-w-0 flex-1">{children}</div>
      {action}
    </div>
  );
}

export function NumberInput({ value, onChange, min, max, step = 2, suffix }: { value: number; onChange: (v: number) => void; min: number; max: number; step?: number; suffix?: string }) {
  return (
    <div className="flex h-9 items-center rounded-lg border border-line bg-raised px-2.5 focus-within:border-accent">
      <input
        type="number"
        className="tnum w-full bg-transparent text-fg focus-visible:outline-none"
        value={value}
        min={min}
        max={max}
        step={step}
        onChange={(e) => onChange(Number(e.target.value))}
        onBlur={(e) => {
          const v = Math.round(Math.min(max, Math.max(min, Number(e.target.value) || min)) / 2) * 2;
          onChange(v);
        }}
      />
      {suffix && <span className="text-faint">{suffix}</span>}
    </div>
  );
}
