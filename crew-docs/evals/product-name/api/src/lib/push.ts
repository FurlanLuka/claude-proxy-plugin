const PUSH_URL = process.env.PUSH_URL ?? '';

export const sendPush = async (userId: string, text: string) => {
    await fetch(`${PUSH_URL}/send`, { method: 'POST', body: JSON.stringify({ userId, text }) });
};
