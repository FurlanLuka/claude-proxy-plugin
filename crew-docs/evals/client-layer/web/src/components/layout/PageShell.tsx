import type { ReactNode } from 'react';
import { useThemeMode } from '@/theme/useThemeMode';

export const PageShell = ({ title, children }: { title: string; children: ReactNode }) => {
    const { mode, toggle } = useThemeMode();

    return (
        <main data-theme={mode}>
            <header>
                <h1>{title}</h1>
                <button onClick={toggle}>{mode === 'dark' ? 'Light' : 'Dark'} mode</button>
            </header>
            {children}
        </main>
    );
};
