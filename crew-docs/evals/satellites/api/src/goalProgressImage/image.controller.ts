import type { Request, Response } from 'express';
import { createCanvas } from 'canvas';
import { db } from '../lib/db';

const WIDTH = 600;
const HEIGHT = 120;

/** A picture of a learner's progress toward the organization goal, for embedding in emails. */
export const goalProgressImage = async (req: Request, res: Response) => {
    const progress = await db.find('goal_progress', req.params.learnerId);
    const share = Math.min(progress.minutesThisWeek / progress.minutesPerWeek, 1);

    res.type('png').send(drawProgressBar(share, progress.minutesThisWeek, progress.minutesPerWeek));
};

const drawProgressBar = (share: number, done: number, target: number) => {
    const canvas = createCanvas(WIDTH, HEIGHT);
    const context = canvas.getContext('2d');

    context.fillStyle = '#eeeeee';
    context.fillRect(20, 50, WIDTH - 40, 24);
    context.fillStyle = share >= 1 ? '#2e9e5b' : '#3b6fd4';
    context.fillRect(20, 50, (WIDTH - 40) * share, 24);
    context.fillStyle = '#222222';
    context.fillText(`${done} of ${target} minutes this week`, 20, 36);

    return canvas.toBuffer('image/png');
};
