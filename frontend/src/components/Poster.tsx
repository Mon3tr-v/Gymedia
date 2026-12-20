import { useState } from "react";
import { Film } from "lucide-react";
import { imageUrl } from "@/lib/api";
import { cn } from "@/lib/utils";

export function Poster({
  path,
  alt,
  className,
  size = "w342",
}: {
  path?: string | null;
  alt?: string;
  className?: string;
  size?: string;
}) {
  const [failed, setFailed] = useState(false);
  if (!path || failed) {
    return (
      <div
        className={cn(
          "flex items-center justify-center bg-gradient-to-br from-indigo-300/80 via-sky-300/80 to-violet-300/80 text-white",
          className,
        )}
      >
        <Film className="h-8 w-8 opacity-80" />
      </div>
    );
  }
  return (
    <img
      src={imageUrl(path, size)}
      alt={alt || ""}
      loading="lazy"
      onError={() => setFailed(true)}
      className={cn("object-cover", className)}
    />
  );
}
