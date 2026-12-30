import { cn } from "@/lib/utils";

function Progress({
  value,
  className,
  label = "进度",
}: {
  value: number;
  className?: string;
  label?: string;
}) {
  const v = Math.max(0, Math.min(100, value || 0));
  return (
    <div
      role="progressbar"
      aria-label={label}
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={Math.round(v)}
      className={cn("h-2.5 w-full overflow-hidden rounded-full bg-white/60 shadow-inner", className)}
    >
      <div
        className="h-full rounded-full bg-gradient-to-r from-blue-500 via-indigo-500 to-violet-500 transition-all duration-500"
        style={{ width: `${v}%` }}
      />
    </div>
  );
}

export { Progress };
