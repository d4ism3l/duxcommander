import * as backup from "./backup/i18n";
import * as extras from "./extras/i18n";
import * as ftp from "./ftp/i18n";
import * as link from "./link/i18n";
import * as queue from "./queue/i18n";
import * as ssh from "./ssh/i18n";
import * as term from "./term/i18n";
import * as tools from "./tools/i18n";
import * as user from "./user/i18n";

export const FEATURE_ES: Record<string, string> = { ...tools.es, ...ssh.es, ...term.es, ...ftp.es, ...link.es, ...extras.es, ...user.es, ...backup.es, ...queue.es };
export const FEATURE_EN: Record<string, string> = { ...tools.en, ...ssh.en, ...term.en, ...ftp.en, ...link.en, ...extras.en, ...user.en, ...backup.en, ...queue.en };
