import {
  Archive, Binary, File, FileCode, FileText, Film, Folder, FolderSymlink, Image, Link2, Music, Sheet, FileType, CornerLeftUp,
  type LucideIcon,
} from "lucide-react";

import type { EntryDto } from "../ipc";

const BY_CATEGORY: Record<EntryDto["cat"], LucideIcon> = {
  folder: Folder,
  image: Image,
  video: Film,
  audio: Music,
  archive: Archive,
  code: FileCode,
  document: FileType,
  spreadsheet: Sheet,
  pdf: FileText,
  executable: Binary,
  text: FileText,
  other: File,
};

export function FileIcon({ entry, size = 16 }: { entry: EntryDto; size?: number }) {
  let Icon = BY_CATEGORY[entry.cat] ?? File;
  if (entry.kind === "symlink") Icon = entry.dir ? FolderSymlink : Link2;
  const folder = entry.cat === "folder";
  return (
    <Icon
      className="file-icon"
      data-kind={entry.cat}
      size={size}
      strokeWidth={size > 22 ? 1.5 : 1.75}
      fill={folder ? "currentColor" : "none"}
      fillOpacity={folder ? 0.22 : undefined}
      aria-hidden
    />
  );
}

export function ParentIcon({ size = 16 }: { size?: number }) {
  return <CornerLeftUp className="file-icon" data-kind="parent" size={size} strokeWidth={1.75} aria-hidden />;
}
