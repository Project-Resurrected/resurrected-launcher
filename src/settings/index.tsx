// Settings and troubleshooting (spec: Settings, layout B): a 220px sub-nav and one panel at a time.
import { useId, useState } from "react";
import { useApi } from "../api/context";
import { useProducts } from "../product/store";
import { PRODUCTS, productById } from "../products";
import { arrowKeys } from "../ui/focus";
import { LauncherPanel, ProductPanel, TroubleshootingPanel } from "./panels";
import "./settings.css";

/** A product's id, or one of the tabs every product shares. */
export type SettingsTab = "launcher" | "troubleshooting" | (string & {});

export const SETTINGS_TABS: readonly [SettingsTab, string][] = [
  ...PRODUCTS.map((p): [SettingsTab, string] => [p.id, p.short]),
  ["launcher", "Launcher"],
  ["troubleshooting", "Troubleshooting"],
];

export function Settings({ initialTab = PRODUCTS[0].id }: { initialTab?: SettingsTab }) {
  const api = useApi();
  const { products, refresh } = useProducts(api);
  const [tab, setTab] = useState<SettingsTab>(initialTab);
  const base = useId();
  const product = productById(tab);

  return (
    <div className="settings-page">
      <div className="subnav">
        <h1>Settings</h1>
        <div
          role="tablist"
          aria-label="Settings sections"
          aria-orientation="vertical"
          // Vertical, but ← → move too: the owner reached for them first (issue 127).
          onKeyDown={arrowKeys("[role=tab]", "both", true)}
        >
          {SETTINGS_TABS.map(([key, name]) => (
            <button
              key={key}
              type="button"
              role="tab"
              id={`${base}-${key}-tab`}
              aria-selected={tab === key}
              // Only the selected tab's panel is rendered.
              aria-controls={tab === key ? `${base}-${key}` : undefined}
              tabIndex={tab === key ? 0 : -1}
              onClick={() => setTab(key)}
            >
              {name}
            </button>
          ))}
        </div>
      </div>
      <div key={tab} className="spanel" role="tabpanel" id={`${base}-${tab}`} aria-labelledby={`${base}-${tab}-tab`}>
        {product && (
          <ProductPanel
            product={product}
            state={products[product.id]?.state ?? null}
            stateFailed={Boolean(products[product.id]?.error)}
            sharedWith={PRODUCTS.filter((p) => {
              const other = products[p.id]?.state;
              const here = products[product.id]?.state?.location?.path;
              return p.id !== product.id && other?.installed && here && other.location?.path === here;
            }).map((p) => p.short)}
            refresh={refresh}
          />
        )}
        {tab === "launcher" && <LauncherPanel />}
        {tab === "troubleshooting" && <TroubleshootingPanel />}
      </div>
    </div>
  );
}
