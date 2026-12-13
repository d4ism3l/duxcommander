import type { Command } from "../commands";
import { commands as backup } from "./backup/commands";
import { commands as extras } from "./extras/commands";
import { commands as ftp } from "./ftp/commands";
import { commands as link } from "./link/commands";
import { commands as queue } from "./queue/commands";
import { commands as ssh } from "./ssh/commands";
import { commands as term } from "./term/commands";
import { commands as tools } from "./tools/commands";
import { commands as user } from "./user/commands";

export const FEATURE_COMMANDS: Command[] = [...tools, ...ssh, ...term, ...ftp, ...link, ...extras, ...user, ...backup, ...queue];
