package io.github.kotoha.ime;

import java.io.*;
import java.util.*;

public class Compare {
    public static void main(String[] args) throws Exception {
        String backend = System.getProperty("backend","bin/llama/libggml-cpu-x64.so");
        if (!"ok".equals(Native.request(Native.LOAD,args[0]))
                || !Neural.load(args[0]+"/zenz.gguf",backend,false)
                || !Neural.load(args[0]+"/small.gguf",backend,true)) throw new IOException("model load");
        int n=0, fast=0, refined=0, completed=0, lists=0;
        long fastMs=0, smallMs=0;
        BufferedReader in = new BufferedReader(new InputStreamReader(System.in,"UTF-8"));
        for (String line; (line=in.readLine())!=null;) {
            String[] fields = line.split("\t");
            String query = fields[0]+"\n"+fields[1]+"\n";
            List<String> expected = Arrays.asList(fields).subList(2,fields.length);
            int length = fields[0].length();
            long t0 = System.nanoTime();
            String draft = length>=2 && length<=128 ? Neural.predict(query,length,false) : null;
            long t1 = System.nanoTime();
            String best = length>=2 && length<=128 ? Neural.predict(query,length,true) : null;
            smallMs += (System.nanoTime()-t1)/1000000; fastMs += (t1-t0)/1000000;
            if (best!=null) lists += best.split("\n").length;
            if (best!=null) completed++;
            if (best==null) best=draft;
            if (expected.contains(top(query,draft))) fast++;
            String chosen = top(query,best);
            if (expected.contains(chosen)) refined++;
            else if (Boolean.getBoolean("misses"))
                System.err.println("MISS\t" + fields[0] + "\t" + chosen + "\t" + expected.get(0)
                    + "\t" + (best == null ? "-" : best.replace("\n", " | ")));
            n++;
        }
        System.out.printf("Cases %d, xsmall %d, cascade %d, small completed %d%n",n,fast,refined,completed);
        System.out.printf("Mean ms: xsmall %d, small %d; small hypotheses %.2f%n",
            fastMs/Math.max(1,n), smallMs/Math.max(1,n), lists/(double)Math.max(1,completed));
    }
    static String top(String query,String draft) {
        return Native.request(Native.CONVERT,draft==null?query:query+"\n"+draft).split("\n")[0];
    }
}
