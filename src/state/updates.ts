import { useEffect, useState } from "react";
import { api, on, type UpdateStatus } from "../lib/api";

/** Live update status from the Rust updater. */
export function useUpdates() {
  const [s, setS] = useState<UpdateStatus | null>(null);
  useEffect(() => {
    api.updateStatus().then(setS);
    const u = on.update(setS);
    return () => {
      u.then((f) => f());
    };
  }, []);
  return s;
}
