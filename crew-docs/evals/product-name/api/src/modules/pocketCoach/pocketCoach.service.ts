import { db } from '../../lib/db';
import { askTutorModel } from './pocketCoachTutor';

const MAX_TURNS = 40;
const DAILY_SESSIONS = 3;

export interface PocketCoachSession {
    id: string;
    userId: string;
    topic: string;
    turns: number;
    finishedAt: string | null;
}

/** A user talks with a spoken tutor about one topic. Three sessions a day at most. */
export const startPocketCoachSession = async (userId: string, topic: string): Promise<PocketCoachSession> => {
    const today = await db.query('select id from pocket_coach_sessions where user_id = $1 and started_on = current_date', [userId]);

    if (today.length >= DAILY_SESSIONS) {
        throw new Error('three Pocket Coach sessions a day');
    }

    return db.insert('pocket_coach_sessions', { userId, topic, turns: 0, finishedAt: null });
};

export const addPocketCoachTurn = async (sessionId: string, text: string) => {
    const session: PocketCoachSession = await db.find('pocket_coach_sessions', sessionId);

    if (session.finishedAt) {
        throw new Error('this Pocket Coach session is finished');
    }

    if (session.turns >= MAX_TURNS) {
        return finishPocketCoachSession(sessionId);
    }

    const reply = await askTutorModel(session.topic, text);

    await db.insert('pocket_coach_turns', { sessionId, text, reply: reply.text, correction: reply.correction });
    await db.update('pocket_coach_sessions', sessionId, { turns: session.turns + 1 });

    return reply;
};

export const finishPocketCoachSession = async (sessionId: string) => {
    await db.update('pocket_coach_sessions', sessionId, { finishedAt: new Date() });

    return getPocketCoachSummary(sessionId);
};

/** What the learner said, the corrections they got, and how many turns the session had. */
export const getPocketCoachSummary = async (sessionId: string) => {
    const turns = await db.query('select * from pocket_coach_turns where session_id = $1 order by created_at', [sessionId]);

    return {
        sessionId,
        turns: turns.length,
        corrections: turns.filter((turn: { correction: string | null }) => turn.correction).map((turn: { correction: string }) => turn.correction),
    };
};
