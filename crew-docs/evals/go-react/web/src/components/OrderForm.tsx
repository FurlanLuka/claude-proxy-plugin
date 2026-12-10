import { useState } from 'react';

const MAX_ITEMS = 12;

export const OrderForm = ({ onSubmit }: { onSubmit: (items: string[]) => void }) => {
    const [items, setItems] = useState<string[]>([]);
    const [draft, setDraft] = useState('');

    const add = () => {
        if (draft && items.length < MAX_ITEMS) {
            setItems([...items, draft]);
            setDraft('');
        }
    };

    return (
        <form
            onSubmit={(event) => {
                event.preventDefault();
                onSubmit(items);
                setItems([]);
            }}
        >
            <input value={draft} onChange={(event) => setDraft(event.target.value)} />
            <button type="button" onClick={add}>
                Add
            </button>
            <button type="submit" disabled={items.length === 0}>
                Send to kitchen
            </button>
        </form>
    );
};
