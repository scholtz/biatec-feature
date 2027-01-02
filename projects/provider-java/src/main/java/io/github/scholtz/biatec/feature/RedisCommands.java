package io.github.scholtz.biatec.feature;

/**
 * The three commands that the saved copy needs, for an application that has a Redis client of its own.
 * The provider does not close it.
 */
public interface RedisCommands {
    /**
     * @return the value, or {@code null} without the key
     * @throws Exception when Redis cannot be asked
     */
    String get(String key) throws Exception;

    /**
     * @param expireMillis after how long Redis deletes the key, or 0 to keep it
     * @throws Exception when it was not stored
     */
    void set(String key, String value, long expireMillis) throws Exception;

    /** @throws Exception when it was not deleted */
    void del(String key) throws Exception;
}
