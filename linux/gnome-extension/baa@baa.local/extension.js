// Thin loader. The real popover lives in ui.js and is imported with a changing query string, so
// `gnome-extensions disable` then `enable` picks up edits without logging out. (Development
// convenience: the shell caches modules by URL, and a Wayland shell cannot be restarted.)
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

export default class BaaLoader extends Extension {
    enable() {
        this._enabling = import(`${this.dir.get_uri()}/ui.js?v=${Date.now()}`).then(mod => {
            if (!this._enabling) return;
            this._ui = new mod.default(this.metadata);
            this._ui.enable();
        }).catch(e => logError(e, 'baa: could not load ui.js'));
    }

    disable() {
        this._enabling = null;
        this._ui?.disable();
        this._ui = null;
    }
}
