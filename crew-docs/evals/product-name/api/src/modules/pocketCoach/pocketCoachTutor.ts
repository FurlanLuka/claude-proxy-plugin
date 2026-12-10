const TUTOR_URL = process.env.TUTOR_URL ?? '';

export interface PocketCoachReply {
    text: string;
    correction: string | null;
}

/** Asks the tutor model for a reply to what the learner said, with a correction when they made a mistake. */
export const askTutorModel = async (topic: string, said: string): Promise<PocketCoachReply> => {
    const response = await fetch(`${TUTOR_URL}/reply`, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ topic, said, style: 'short spoken sentences' }),
    });
    const body = await response.json();

    return { text: body.reply, correction: body.correction ?? null };
};
