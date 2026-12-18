import {
  AlignJustify, AppWindow, ArrowDownAZ, ArrowLeft, ArrowLeftRight, ArrowRight, ArrowUp, Bookmark, BookmarkPlus, CalendarClock, CheckCheck,
  ChevronLeft, ChevronRight, ClipboardCopy, ClipboardList, ClipboardPaste, Clock, Columns2, Columns3, Combine, Command, Copy, Diff, Equal, Eye, EyeOff,
  FileCheck2, FileCode2, FileDown, FileInput, FileKey, FileOutput, FilePen, FileText, FileUp, FolderInput, FolderOpen, FolderPlus, FolderTree,
  GitCompare, Globe, HardDrive, Hash, Home, Info, KeyRound, Layers, LayoutGrid, Link, Link2, List, ListChecks, ListTree, Lock, LogOut,
  MessageSquareText, Moon, MousePointerClick, MoveRight, Package, PackageOpen, Palette, PanelRight, Pencil, Pin, Plus, Redo2, RefreshCw, Replace, Ruler,
  Scissors, Search, Send, Server, Settings, ShieldCheck, Sparkles, SquareSlash, SquareTerminal, Star, Tag, TerminalSquare, Trash, Trash2, Undo2,
  Upload, Wrench, X, XCircle, type LucideIcon,
} from "lucide-react";

/** Icono de cada comando en los menús, el menú contextual y la paleta. */
export const COMMAND_ICONS: Record<string, LucideIcon> = {
  "dux.app.about": Info, "dux.app.palette": Command, "dux.app.quit": LogOut, "dux.app.settings": Settings,
  "dux.archive.pack": Package, "dux.archive.unpack": PackageOpen, "dux.archive.test": FileCheck2,
  "dux.queue.toggle": Layers, "dux.queue.history": Clock, "dux.queue.export": FileDown, "dux.queue.import": FileUp, "dux.queue.clear": XCircle,
  "dux.clip.copyNames": ClipboardCopy, "dux.clip.copyPaths": ClipboardList, "dux.clip.copyDir": FolderInput, "dux.clip.paste": ClipboardPaste, "dux.side.toggle": PanelRight, "dux.side.pin": Pin,
  "dux.entry.edit": FilePen, "dux.entry.open": FolderOpen, "dux.entry.openWith": AppWindow, "dux.entry.view": Eye, "dux.file.comment": MessageSquareText, "dux.file.properties": FileText,
  "dux.ftp.connect": Upload, "dux.link.send": Send,
  "dux.nav.addFavorite": BookmarkPlus, "dux.nav.back": ArrowLeft, "dux.nav.editPath": Pencil, "dux.nav.favorites": Star,
  "dux.nav.forward": ArrowRight, "dux.nav.home": Home, "dux.nav.parent": ArrowUp, "dux.nav.recent": Clock, "dux.nav.root": HardDrive,
  "dux.ops.attrs": CalendarClock, "dux.ops.copy": Copy, "dux.ops.delete": Trash2, "dux.ops.deletePermanent": Trash,
  "dux.ops.hardlink": Link2, "dux.ops.mkdir": FolderPlus, "dux.ops.move": MoveRight, "dux.ops.redo": Redo2, "dux.ops.rename": Pencil,
  "dux.ops.symlink": Link, "dux.ops.undo": Undo2,
  "dux.remote.menu": Globe, "dux.search.files": Search,
  "dux.select.all": CheckCheck, "dux.select.invert": ArrowLeftRight, "dux.select.loadFile": FileInput, "dux.select.mask": Plus,
  "dux.select.none": XCircle, "dux.select.restore": Undo2, "dux.select.sameExt": Layers, "dux.select.save": Bookmark,
  "dux.select.saveFile": FileOutput, "dux.select.toggle": MousePointerClick, "dux.select.unmask": X, "dux.select.unsameExt": SquareSlash,
  "dux.shelf.add": FileDown, "dux.shelf.show": FileUp,
  "dux.sort.date": CalendarClock, "dux.sort.ext": FileCode2, "dux.sort.name": ArrowDownAZ, "dux.sort.size": Ruler,
  "dux.ssh.authorized": ShieldCheck, "dux.ssh.catalog": Server, "dux.ssh.connect": TerminalSquare, "dux.ssh.keys": KeyRound,
  "dux.tab.close": X, "dux.tab.lock": Lock, "dux.tab.moveLeft": ChevronLeft, "dux.tab.moveRight": ChevronRight, "dux.tab.toOther": ArrowLeftRight, "dux.tab.copyToOther": Copy, "dux.tab.new": Plus,
  "dux.tab.next": ChevronRight, "dux.tab.prev": ChevronLeft,
  "dux.term.close": X, "dux.term.new": SquareTerminal, "dux.term.toggle": PanelRight,
  "dux.theme.nextPalette": Palette, "dux.theme.toggle": Moon,
  "dux.tools.checksumCreate": Hash, "dux.tools.checksumVerify": FileCheck2, "dux.tools.compareDirs": GitCompare,
  "dux.tools.decode": FileText, "dux.tools.diff": Diff, "dux.tools.diskUsage": LayoutGrid, "dux.view.thumbs": LayoutGrid, "dux.tools.encode": FileKey,
  "dux.tools.join": Combine, "dux.tools.multiRename": Replace, "dux.tools.organize": Sparkles, "dux.tools.split": Scissors,
  "dux.tools.syncDirs": FolderInput,
  "dux.user.editButtons": Wrench, "dux.user.editMenu": ListChecks, "dux.user.menu": List,
  "dux.view.branch": ListTree, "dux.view.brief": AlignJustify, "dux.view.columns": Columns3, "dux.view.full": List,
  "dux.view.quick": Eye, "dux.view.quickWindow": AppWindow, "dux.view.refresh": RefreshCw, "dux.view.swapPanels": ArrowLeftRight, "dux.view.targetEqualsSource": Equal,
  "dux.view.toggleHidden": EyeOff, "dux.view.toggleLayout": Columns2, "dux.view.tree": FolderTree,
};

export function commandIcon(id: string): LucideIcon | undefined {
  return COMMAND_ICONS[id] ?? (id.startsWith("dux.tag.") ? Tag : undefined);
}
