import { useState } from 'react';

const PRESETS = [10, 15, 20];

/** Splits a bill and adds a tip. Runs on the tablet only; nothing is sent anywhere. */
export const TipCalculatorPage = () => {
    const [bill, setBill] = useState(0);
    const [percent, setPercent] = useState(15);
    const [guests, setGuests] = useState(1);

    const perGuest = splitWithTip(bill, percent, guests);

    return (
        <section>
            <input type="number" value={bill} onChange={(event) => setBill(Number(event.target.value))} />
            {PRESETS.map((preset) => (
                <button key={preset} onClick={() => setPercent(preset)}>
                    {preset}%
                </button>
            ))}
            <input type="number" min={1} value={guests} onChange={(event) => setGuests(Number(event.target.value))} />
            <p>Each guest pays {perGuest.toFixed(2)}</p>
        </section>
    );
};

export const splitWithTip = (bill: number, percent: number, guests: number) => {
    const total = bill * (1 + percent / 100);

    return Math.ceil((total / Math.max(guests, 1)) * 100) / 100;
};
