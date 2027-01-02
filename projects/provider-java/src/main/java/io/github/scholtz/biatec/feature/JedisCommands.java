package io.github.scholtz.biatec.feature;

import java.net.URI;
import redis.clients.jedis.Jedis;
import redis.clients.jedis.params.SetParams;

/**
 * The commands over a connection of Jedis, which is an optional dependency. One connection, opened for
 * the first command and again after one that failed, so nothing waits in a queue while Redis is away.
 */
final class JedisCommands implements RedisCommands, AutoCloseable {
    private final URI uri;
    private final int timeout;
    private Jedis jedis;

    JedisCommands(URI uri, int timeout) {
        this.uri = uri;
        this.timeout = timeout;
    }

    private interface Command<T> {
        T run(Jedis jedis);
    }

    private synchronized <T> T run(Command<T> command) {
        if (jedis == null) {
            jedis = new Jedis(uri, timeout, timeout);
        }
        try {
            return command.run(jedis);
        } catch (RuntimeException e) {
            close();
            throw e;
        }
    }

    @Override
    public String get(String key) {
        return run(client -> client.get(key));
    }

    @Override
    public void set(String key, String value, long expireMillis) {
        run(client -> expireMillis > 0
                ? client.set(key, value, SetParams.setParams().px(expireMillis))
                : client.set(key, value));
    }

    @Override
    public void del(String key) {
        run(client -> client.del(key));
    }

    @Override
    public synchronized void close() {
        if (jedis != null) {
            try {
                jedis.close();
            } catch (RuntimeException e) {
                // It is not connected.
            }
            jedis = null;
        }
    }
}
