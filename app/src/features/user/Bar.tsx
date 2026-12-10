import { safeName } from "../../format";
import type { UserItem } from "../../ipc";
import { useSettings, useT } from "../../store/settings";
import type { Translate } from "../../i18n";
import { useUi } from "../../store/ui";
import { commandIcon } from "../../commandIcons";
import { MenuIcon } from "../../components/Chrome";
import { USER_ICONS, isSeparator, openUserEditor, runUserItem } from "./store";

function itemTip(t: Translate, item: UserItem): string {
  const target = item.command ? t(`cmd.${item.command}`) : item.args ? `${item.program} ${item.args}` : item.program;
  return safeName(item.title === target ? item.title : `${item.title} — ${target}`);
}

/** Botones de usuario, a continuación de los fijos de la barra de herramientas. */
export function UserButtons() {
  const t = useT();
  const buttons = useSettings((s) => s.settings.buttons);
  if (!buttons.length) return null;
  return (
    <>
      <span className="tool-sep" />
      {buttons.map((b, i) => {
        if (isSeparator(b)) return <span key={i} className="tool-sep" />;
        const Icon = USER_ICONS[b.icon] ?? (b.command ? commandIcon(b.command) : undefined);
        const tip = itemTip(t, b);
        return (
          <button
            key={i}
            type="button"
            className="tool user-tool"
            title={tip}
            aria-label={tip}
            onClick={() => void runUserItem("buttons", i)}
            onContextMenu={(e) => {
              e.preventDefault();
              openUserEditor("buttons");
            }}
          >
            {Icon ? <Icon size={17} strokeWidth={1.75} aria-hidden /> : <span className="user-tool-text" aria-hidden>{safeName(b.title).slice(0, 2)}</span>}
          </button>
        );
      })}
    </>
  );
}

/** Menú «Usuario» de la barra de menús: las entradas del usuario y, al final, «Editar menú…». */
export function UserMenu() {
  const t = useT();
  const open = useUi((s) => s.openMenu);
  const items = useSettings((s) => s.settings.user_menu);
  const isOpen = open === "user";
  return (
    <div className="menu">
      <button
        className="menu-title"
        aria-haspopup="menu"
        aria-expanded={isOpen}
        data-on={isOpen || undefined}
        onClick={() => useUi.setState({ openMenu: isOpen ? null : "user" })}
        onMouseEnter={() => open && !isOpen && useUi.setState({ openMenu: "user" })}
      >
        {t("menu.user")}
      </button>
      {isOpen && (
        <div className="menu-popup" role="menu">
          {items.map((item, i) =>
            isSeparator(item) ? (
              <div key={i} className="menu-sep" role="separator" />
            ) : (
              <button
                key={i}
                role="menuitem"
                className="menu-item"
                title={itemTip(t, item)}
                onClick={() => {
                  useUi.setState({ openMenu: null });
                  void runUserItem("menu", i);
                }}
              >
                <MenuIcon icon={USER_ICONS[item.icon]} id={item.command || undefined} />
                <span className="menu-label">{safeName(item.title)}</span>
                <span className="menu-key" />
              </button>
            ),
          )}
          {items.length > 0 && <div className="menu-sep" role="separator" />}
          <button role="menuitem" className="menu-item" onClick={() => openUserEditor("menu")}>
            <MenuIcon id="dux.user.editMenu" />
            <span className="menu-label">{t("cmd.dux.user.editMenu")}</span>
            <span className="menu-key" />
          </button>
          <button role="menuitem" className="menu-item" onClick={() => openUserEditor("buttons")}>
            <MenuIcon id="dux.user.editButtons" />
            <span className="menu-label">{t("cmd.dux.user.editButtons")}</span>
            <span className="menu-key" />
          </button>
        </div>
      )}
    </div>
  );
}
