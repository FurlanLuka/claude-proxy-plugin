import { useEffect, useState } from 'react';

type Mode = 'light' | 'dark';

const STORAGE_KEY = 'theme-mode';

/** Light or dark, remembered in the browser. Nothing is sent to the server. */
export const useThemeMode = () => {
    const [mode, setMode] = useState<Mode>(() => (localStorage.getItem(STORAGE_KEY) as Mode) ?? 'light');

    useEffect(() => {
        localStorage.setItem(STORAGE_KEY, mode);
    }, [mode]);

    const toggle = () => setMode(mode === 'dark' ? 'light' : 'dark');

    return { mode, toggle };
};
