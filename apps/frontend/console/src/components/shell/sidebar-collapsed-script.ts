/** localStorage key for the console sidebar rail (separate from the dashboard's). */
export const SIDEBAR_COLLAPSED_KEY = "reloop-console-sidebar-collapsed";

/**
 * Runs in <head> before paint: mirrors the saved rail state onto
 * `<html data-sidebar-collapsed>` so the loading chrome (`sidebar-collapsed:`
 * variant) renders at the right width before React hydrates.
 */
export const SIDEBAR_COLLAPSED_PRE_PAINT_SCRIPT = `try{if(localStorage.getItem(${JSON.stringify(SIDEBAR_COLLAPSED_KEY)})==="1")document.documentElement.dataset.sidebarCollapsed="true"}catch(e){}`;
