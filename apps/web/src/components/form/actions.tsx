import type { ReactNode } from "react";
import { cx } from "../../lib/cx";

/**
 * Button row that ends a form. Order: Cancel, then the main action. `status` sits at the start
 * ("Unsaved changes", "Saved"). Modal footers already are one.
 */
export function FormActions({ status, children, className }: { status?: ReactNode; children: ReactNode; className?: string }) {
  return (
    <div className={cx("form-actions", className)}>
      {status ? (
        <span role="status" className="mr-auto min-w-0 text-xs text-faint">
          {status}
        </span>
      ) : null}
      {children}
    </div>
  );
}
