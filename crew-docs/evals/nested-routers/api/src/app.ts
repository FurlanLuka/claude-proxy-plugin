import express from 'express';
import { v1 } from './routes/v1';
import { requireUser } from './lib/auth';

export const app = express();

app.use(express.json());
app.use('/v1', requireUser, v1);
