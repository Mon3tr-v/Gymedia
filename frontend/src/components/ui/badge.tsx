import * as React from "react";
import { cva, type VariantProps } from "class-variance-authority";
import { cn } from "@/lib/utils";

const badgeVariants = cva(
  "inline-flex items-center gap-1 rounded-full border px-2.5 py-0.5 text-xs font-medium transition-colors",
  {
    variants: {
      variant: {
        default: "border-transparent bg-slate-900 text-white",
        secondary: "border-white/60 bg-white/70 text-slate-700",
        success: "border-emerald-200/70 bg-emerald-50/80 text-emerald-700",
        warning: "border-amber-200/70 bg-amber-50/80 text-amber-700",
        danger: "border-rose-200/70 bg-rose-50/80 text-rose-700",
        info: "border-indigo-200/70 bg-indigo-50/80 text-indigo-700",
        outline: "border-white/70 bg-white/40 text-slate-600",
      },
    },
    defaultVariants: { variant: "secondary" },
  },
);

export interface BadgeProps
  extends React.HTMLAttributes<HTMLDivElement>,
    VariantProps<typeof badgeVariants> {}

function Badge({ className, variant, ...props }: BadgeProps) {
  return <div className={cn(badgeVariants({ variant }), className)} {...props} />;
}

export { Badge, badgeVariants };
