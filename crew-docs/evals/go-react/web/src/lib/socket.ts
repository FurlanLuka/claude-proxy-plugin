type Listener = (data: unknown) => void;

const listeners = new Map<string, Set<Listener>>();
let socket: WebSocket | undefined;

const connect = () => {
    socket = new WebSocket(`${location.origin.replace('http', 'ws')}/ws`);
    socket.onmessage = (message) => {
        const { event, data } = JSON.parse(message.data);
        listeners.get(event)?.forEach((listener) => listener(data));
    };
    socket.onclose = () => setTimeout(connect, 1000);
};

/** Listens for one named event from the server. Returns how to stop. */
export const subscribe = (event: string, listener: Listener) => {
    if (!socket) {
        connect();
    }

    const set = listeners.get(event) ?? new Set();
    set.add(listener);
    listeners.set(event, set);

    return () => set.delete(listener);
};
